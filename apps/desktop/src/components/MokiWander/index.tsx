import gsap from "gsap";
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { pickNextMokiGreeting } from "../MokiBrand/greetings";
import { GsapSkeletalMokiDriver } from "./GsapSkeletalMokiDriver";
import { MokiSkeletalRig } from "./MokiSkeletalRig";
import { getSprintRunway, getWordmarkDockTarget, planWanderRoute } from "./routePlanner";
import {
  WORDMARK_SLOT_METRICS,
  type JumpStyle,
  type MokiActorDriver,
  type MokiRigRefs,
} from "./types";
import styles from "./index.module.scss";

export interface MokiWanderContextValue {
  wandering: boolean;
  sprinting: boolean;
  triggerWander: () => void;
  cancelWander: () => void;
  recallSprint: () => void;
}

const noop = () => undefined;

const MokiWanderContext = createContext<MokiWanderContextValue>({
  wandering: false,
  sprinting: false,
  triggerWander: noop,
  cancelWander: noop,
  recallSprint: noop,
});

export function useMokiWander(): MokiWanderContextValue {
  return useContext(MokiWanderContext);
}

function prefersReducedMotion(): boolean {
  return (
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches
  );
}

function MokiFootFlames({ idPrefix }: Readonly<{ idPrefix: string }>) {
  return (
    <svg
      aria-hidden="true"
      className={styles.flame_svg}
      viewBox="-44 -20 56 26"
      xmlns="http://www.w3.org/2000/svg"
    >
      <defs>
        <radialGradient id={`${idPrefix}_ground_glow`} cx="50%" cy="50%" r="50%">
          <stop offset="0%" stopColor="#FFB347" stopOpacity="0.38" />
          <stop offset="65%" stopColor="#FF8833" stopOpacity="0.14" />
          <stop offset="100%" stopColor="#FF8833" stopOpacity="0" />
        </radialGradient>
        <linearGradient id={`${idPrefix}_outer`} x1="100%" y1="50%" x2="0%" y2="50%">
          <stop offset="0%" stopColor="#FFD166" stopOpacity="0.9" />
          <stop offset="52%" stopColor="#FF9233" stopOpacity="0.78" />
          <stop offset="100%" stopColor="#FF6B2B" stopOpacity="0" />
        </linearGradient>
        <linearGradient id={`${idPrefix}_mid`} x1="100%" y1="50%" x2="0%" y2="50%">
          <stop offset="0%" stopColor="#FFF7D6" stopOpacity="0.92" />
          <stop offset="62%" stopColor="#FFBE55" stopOpacity="0.72" />
          <stop offset="100%" stopColor="#FF8C38" stopOpacity="0" />
        </linearGradient>
        <radialGradient id={`${idPrefix}_core`} cx="68%" cy="52%" r="55%">
          <stop offset="0%" stopColor="#FFFDF2" stopOpacity="0.95" />
          <stop offset="55%" stopColor="#FFE699" stopOpacity="0.65" />
          <stop offset="100%" stopColor="#FFB347" stopOpacity="0" />
        </radialGradient>
      </defs>

      {/* 柔和脚底暖光 */}
      <ellipse cx="-8" cy="1.2" rx="14" ry="3" fill={`url(#${idPrefix}_ground_glow)`} />

      {/* 轻巧收敛的外层暖橙小火苗 */}
      <g className={styles.flame_outer}>
        <path
          d="M 4 0.5 C 5.5 -3, 1.5 -7, -4 -5.5 C -8 -10.5, -16 -9.5, -21 -4.5 C -27 -7, -33 -4.5, -38 -1 C -30 1.8, -22 3.2, -14 2.4 C -7 4, 1.5 3.2, 4 0.5 Z"
          fill={`url(#${idPrefix}_outer)`}
        />
      </g>

      {/* 中层浅金跃动焰舌 */}
      <g className={styles.flame_mid}>
        <path
          d="M 3 0.4 C 4 -2, 0.8 -5, -4 -3.6 C -8 -7.2, -14.5 -6.2, -19.5 -2.4 C -23.5 -3.8, -27.5 -2.2, -30 -0.4 C -23 1.4, -15 2.4, -8 1.8 C -3 2.8, 1.2 2.2, 3 0.4 Z"
          fill={`url(#${idPrefix}_mid)`}
        />
      </g>

      {/* 脚跟微亮暖芯 */}
      <g className={styles.flame_core}>
        <ellipse cx="-4" cy="-0.4" rx="7.5" ry="2.6" fill={`url(#${idPrefix}_core)`} />
      </g>

      {/* 3 颗细小轻盈火星 */}
      <circle className={styles.flame_spark_1} cx="-8" cy="-2.5" r="1.15" fill="#FFE07D" />
      <circle className={styles.flame_spark_2} cx="-12" cy="-5" r="0.95" fill="#FFA24C" />
      <circle className={styles.flame_spark_3} cx="-6" cy="-1.2" r="0.85" fill="#FFF3C4" />
    </svg>
  );
}

export function MokiWanderProvider({
  children,
  canWander = true,
  canSprint,
  sprintAlert = false,
  onRecallSprint,
}: Readonly<{
  children: ReactNode;
  /** 当侧栏展开且无全屏模态弹窗遮挡时允许巡游；切换为 false 时自动安全归位。 */
  canWander?: boolean;
  /** 允许在左上角字标原地火焰奔跑的条件（默认跟随 canWander，可在隐藏主对话栏时仍保留侧栏奔跑）。 */
  canSprint?: boolean;
  /** 存在未读通知且未被手动召回时，Moki 脱离字标在当前位置左右带火持续奔跑。 */
  sprintAlert?: boolean;
  /** 用户点击奔跑中的 Moki 或空槽位召回休息时通知上层记录召回状态。 */
  onRecallSprint?: () => void;
}>) {
  const effectiveCanSprint = canSprint ?? canWander;
  const flameIdPrefix = `mflame_${useId().replace(/[^a-zA-Z0-9_-]/g, "")}`;
  const [wandering, setWandering] = useState(false);
  const [sprinting, setSprinting] = useState(false);
  const [flameActive, setFlameActive] = useState(false);
  const [turnBurst, setTurnBurst] = useState(false);
  const [interactive, setInteractive] = useState(false);
  const [bubbleText, setBubbleText] = useState("");
  const [bubbleVisible, setBubbleVisible] = useState(false);
  const [pageVisible, setPageVisible] = useState(
    () => typeof document === "undefined" || document.visibilityState === "visible",
  );

  const rigRefs = useRef<MokiRigRefs | null>(null);
  const driverRef = useRef<MokiActorDriver | null>(null);
  const actorWrapRef = useRef<HTMLDivElement>(null);
  const flameWrapRef = useRef<HTMLDivElement>(null);
  const shadowRef = useRef<HTMLDivElement>(null);
  const bubbleRef = useRef<HTMLDivElement>(null);

  const posRef = useRef({ x: 0, y: 0, size: 28 });
  const runIdRef = useRef(0);
  const activeRef = useRef(false);
  const modeRef = useRef<"idle" | "wander" | "sprint" | "sprint-returning">("idle");
  const phaseRef = useRef<"idle" | "outbound" | "dwelling" | "returning">("idle");
  const dwellFinishRef = useRef<(() => void) | null>(null);
  const dwellTimerRef = useRef<number | null>(null);
  const reducedTimerRef = useRef<number | null>(null);
  const turnBurstTimerRef = useRef<number | null>(null);
  const bumpedElsRef = useRef<Set<HTMLElement>>(new Set());
  const activeTweensRef = useRef<Set<gsap.core.Tween>>(new Set());
  const currentPerchElRef = useRef<HTMLElement | null>(null);
  const onRecallSprintRef = useRef(onRecallSprint);
  onRecallSprintRef.current = onRecallSprint;

  const clearDwellTimer = useCallback(() => {
    if (dwellTimerRef.current !== null) {
      window.clearTimeout(dwellTimerRef.current);
      dwellTimerRef.current = null;
    }
  }, []);

  const clearReducedTimer = useCallback(() => {
    if (reducedTimerRef.current !== null) {
      window.clearTimeout(reducedTimerRef.current);
      reducedTimerRef.current = null;
    }
  }, []);

  const clearTurnBurstTimer = useCallback(() => {
    if (turnBurstTimerRef.current !== null) {
      window.clearTimeout(turnBurstTimerRef.current);
      turnBurstTimerRef.current = null;
    }
  }, []);

  const clearCardBumps = useCallback(() => {
    for (const el of bumpedElsRef.current) {
      el.classList.remove("moki-card-land-bump");
    }
    bumpedElsRef.current.clear();
  }, []);

  const killFlightTweens = useCallback(() => {
    for (const tween of activeTweensRef.current) {
      tween.kill();
    }
    activeTweensRef.current.clear();
  }, []);

  const positionBubbleNearActor = useCallback((footX: number, footY: number, size: number) => {
    const bubbleEl = bubbleRef.current;
    if (!bubbleEl) return;
    const headTopY = footY - size * 0.78;
    const approxHalfWidth = Math.min(148, Math.max(96, bubbleEl.offsetWidth / 2 || 118));
    const clampedCenterX = Math.max(
      16 + approxHalfWidth,
      Math.min(window.innerWidth - 16 - approxHalfWidth, footX),
    );
    const bubbleTop = Math.max(14, headTopY - (bubbleEl.offsetHeight || 34) - 10);
    bubbleEl.style.left = `${clampedCenterX - approxHalfWidth}px`;
    bubbleEl.style.top = `${bubbleTop}px`;
  }, []);

  const setActorFootPosition = useCallback(
    (x: number, y: number, elevation: number, size: number, shadowVisible: boolean) => {
      posRef.current = { x, y, size };
      const wrap = actorWrapRef.current;
      const shadow = shadowRef.current;
      if (wrap) {
        const left = x - size * WORDMARK_SLOT_METRICS.artboardFootRatioX;
        const top = y - size * WORDMARK_SLOT_METRICS.artboardFootRatioY;
        wrap.style.width = `${size}px`;
        wrap.style.height = `${size}px`;
        wrap.style.transform = `translate3d(${left}px, ${top}px, 0)`;
      }
      if (shadow) {
        if (!shadowVisible) {
          shadow.style.opacity = "0";
        } else {
          const shadowW = size * 0.44;
          const shadowH = size * 0.11;
          const groundY = y + elevation;
          const scale = Math.max(0.32, 1 - elevation / 230);
          const opacity = Math.max(0.14, 0.86 - elevation / 200);
          shadow.style.width = `${shadowW}px`;
          shadow.style.height = `${shadowH}px`;
          shadow.style.opacity = `${opacity}`;
          shadow.style.transform = `translate3d(${x - shadowW / 2}px, ${groundY - shadowH / 2}px, 0) scale(${scale})`;
        }
      }
    },
    [],
  );

  const setFlameFootPosition = useCallback((x: number, y: number, direction: -1 | 1, size: number) => {
    const flame = flameWrapRef.current;
    if (!flame) return;
    const flameW = Math.max(34, size * 0.98);
    const flameH = Math.max(16, size * 0.46);
    // SVG viewBox="-44 -20 56 26" 中 (0, 0) 对应 (44/56, 20/26) 脚底接触点；水平翻转确保小火苗紧贴脚跟后侧。
    const pivotX = flameW * (44 / 56);
    const pivotY = flameH * (20 / 26);
    flame.style.width = `${flameW}px`;
    flame.style.height = `${flameH}px`;
    flame.style.transform = `translate3d(${x - direction * 2}px, ${y + 0.5}px, 0) scaleX(${direction}) translate3d(${-pivotX}px, ${-pivotY}px, 0)`;
  }, []);

  const triggerTurnBurst = useCallback(() => {
    clearTurnBurstTimer();
    setTurnBurst(true);
    turnBurstTimerRef.current = window.setTimeout(() => {
      turnBurstTimerRef.current = null;
      setTurnBurst(false);
    }, 150);
  }, [clearTurnBurstTimer]);

  const bumpCard = useCallback((el: HTMLElement | null) => {
    if (
      !el ||
      el.hasAttribute("data-moki-wordmark-home") ||
      el.getAttribute("data-moki-perch") === "sidebar-scroll-top"
    ) {
      return;
    }
    el.classList.remove("moki-card-land-bump");
    // 强制回流以重播弹性下压动画
    void el.offsetWidth;
    el.classList.add("moki-card-land-bump");
    bumpedElsRef.current.add(el);
    window.setTimeout(() => {
      el.classList.remove("moki-card-land-bump");
      bumpedElsRef.current.delete(el);
    }, 380);
  }, []);

  const cancelWander = useCallback(() => {
    runIdRef.current += 1;
    activeRef.current = false;
    modeRef.current = "idle";
    phaseRef.current = "idle";
    currentPerchElRef.current = null;
    clearDwellTimer();
    clearReducedTimer();
    clearTurnBurstTimer();
    dwellFinishRef.current = null;
    killFlightTweens();
    clearCardBumps();
    driverRef.current?.resetIdle();
    driverRef.current?.setFacing(0);
    driverRef.current?.setLook(0, 0);
    if (actorWrapRef.current) actorWrapRef.current.style.opacity = "0";
    if (shadowRef.current) shadowRef.current.style.opacity = "0";
    setFlameActive(false);
    setTurnBurst(false);
    setInteractive(false);
    setBubbleVisible(false);
    setSprinting(false);
    setWandering(false);
  }, [clearCardBumps, clearDwellTimer, clearReducedTimer, clearTurnBurstTimer, killFlightTweens]);

  // 初始化 GSAP 骨骼驱动器
  useEffect(() => {
    const refs = rigRefs.current;
    if (!refs) return undefined;
    const driver = new GsapSkeletalMokiDriver(refs);
    driverRef.current = driver;
    return () => {
      driver.dispose();
      driverRef.current = null;
    };
  }, []);

  // 巡游期间监听全局鼠标移动，驱动 Moki 眼睛实时跟随光标（火焰冲刺时眼睛专心看前进方向）
  useEffect(() => {
    if (!wandering || sprinting) return undefined;
    const onPointerMove = (event: PointerEvent) => {
      const driver = driverRef.current;
      if (!driver) return;
      const { x, y, size } = posRef.current;
      const headY = y - size * 0.42;
      const lookX = Math.max(-1, Math.min(1, (event.clientX - x) / 280));
      const lookY = Math.max(-1, Math.min(1, (event.clientY - headY) / 220));
      driver.setLook(lookX, lookY);
    };
    window.addEventListener("pointermove", onPointerMove, { passive: true });
    return () => window.removeEventListener("pointermove", onPointerMove);
  }, [wandering, sprinting]);

  // 组件卸载时彻底清理所有补间与定时器
  useEffect(() => () => {
    cancelWander();
  }, [cancelWander]);

  // 持续监听窗口前后台切换：切后台时暂停动画省电，切回前台若有未读通知立即恢复带火奔跑
  useEffect(() => {
    const onVisibilityChange = () => {
      const visible = document.visibilityState === "visible";
      setPageVisible(visible);
      if (!visible && activeRef.current) {
        cancelWander();
      }
    };
    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => document.removeEventListener("visibilitychange", onVisibilityChange);
  }, [cancelWander]);

  // 侧栏收起或弹窗遮挡时安全收起（不清除上层未读通知，恢复可见后若仍有未读会自动续跑）
  useEffect(() => {
    if (!canWander && modeRef.current === "wander") {
      cancelWander();
    } else if (!effectiveCanSprint && (modeRef.current === "sprint" || modeRef.current === "sprint-returning")) {
      cancelWander();
    }
  }, [canWander, effectiveCanSprint, cancelWander]);

  useEffect(() => {
    if (!wandering && !sprinting) return undefined;
    const onResize = () => {
      if (modeRef.current === "wander") cancelWander();
    };
    window.addEventListener("resize", onResize);
    return () => {
      window.removeEventListener("resize", onResize);
    };
  }, [wandering, sprinting, cancelWander]);

  const sleep = useCallback((ms: number, runId: number): Promise<boolean> => {
    return new Promise((resolve) => {
      window.setTimeout(() => resolve(runIdRef.current === runId), ms);
    });
  }, []);

  const hopToPoint = useCallback(
    (
      targetX: number,
      targetY: number,
      targetSize: number,
      jumpStyle: JumpStyle,
      arcLiftPx: number,
      runId: number,
      landCardEl: HTMLElement | null,
      showShadowOnLand: boolean,
    ): Promise<boolean> => {
      return new Promise((resolve) => {
        if (runIdRef.current !== runId) {
          resolve(false);
          return;
        }
        const driver = driverRef.current;
        const startX = posRef.current.x;
        const startY = posRef.current.y;
        const startSize = posRef.current.size;

        const dx = targetX - startX;
        const dy = targetY - startY;
        const dist = Math.hypot(dx, dy);
        const facing = dx > 10 ? 1 : dx < -10 ? -1 : 0;

        driver?.setFacing(facing);
        driver?.crouch();

        const launchTimer = window.setTimeout(() => {
          if (runIdRef.current !== runId) {
            resolve(false);
            return;
          }
          driver?.takeOff(jumpStyle);

          const duration = Math.max(0.4, Math.min(0.68, 0.34 + dist / 1450));
          const ctrlY = Math.min(startY, targetY) - Math.max(44, arcLiftPx);
          const proxy = { u: 0 };

          const tween = gsap.to(proxy, {
            u: 1,
            duration,
            ease: "power1.inOut",
            onUpdate: () => {
              if (runIdRef.current !== runId) return;
              const u = proxy.u;
              const inv = 1 - u;
              const x = startX + dx * u;
              const y = inv * inv * startY + 2 * inv * u * ctrlY + u * u * targetY;
              const groundY = startY + dy * u;
              const elevation = Math.max(0, groundY - y);
              const size = startSize + (targetSize - startSize) * u;
              setActorFootPosition(x, y, elevation, size, showShadowOnLand || u < 0.85);
            },
            onComplete: () => {
              activeTweensRef.current.delete(tween);
              if (runIdRef.current !== runId) {
                resolve(false);
                return;
              }
              setActorFootPosition(targetX, targetY, 0, targetSize, showShadowOnLand);
              driver?.setFacing(0);
              driver?.land();
              bumpCard(landCardEl);
              resolve(true);
            },
          });
          activeTweensRef.current.add(tween);
        }, 150);

        // 若在蓄力阶段被取消，避免遗留定时器
        const guard = window.setInterval(() => {
          if (runIdRef.current !== runId) {
            window.clearTimeout(launchTimer);
            window.clearInterval(guard);
            resolve(false);
          }
        }, 50);
        window.setTimeout(() => window.clearInterval(guard), 260);
      });
    },
    [bumpCard, setActorFootPosition],
  );

  /** 平滑熄灭火焰并让 Moki 从跑道优雅跳回 Moki 字标槽位。 */
  const stopSprintGracefully = useCallback(() => {
    if (modeRef.current !== "sprint") return;
    const runId = ++runIdRef.current;
    modeRef.current = "sprint-returning";
    killFlightTweens();
    clearTurnBurstTimer();
    setFlameActive(false);
    setTurnBurst(false);
    setInteractive(false);

    const wordmarkHost = document.querySelector<HTMLElement>('[data-moki-wordmark-home="true"]');
    const latestHome = wordmarkHost ? getWordmarkDockTarget(wordmarkHost) : null;
    if (!latestHome) {
      cancelWander();
      return;
    }

    const startX = posRef.current.x;
    const startY = posRef.current.y;
    const startSize = posRef.current.size;
    const dx = latestHome.x - startX;
    const dy = latestHome.y - startY;
    const driver = driverRef.current;
    driver?.setFacing(dx > 6 ? 1 : dx < -6 ? -1 : 0);
    driver?.takeOff(0);

    const proxy = { u: 0 };
    const ctrlY = Math.min(startY, latestHome.y) - 24;
    const tween = gsap.to(proxy, {
      u: 1,
      duration: 0.34,
      ease: "power2.inOut",
      onUpdate: () => {
        if (runIdRef.current !== runId) return;
        const u = proxy.u;
        const inv = 1 - u;
        const x = startX + dx * u;
        const y = inv * inv * startY + 2 * inv * u * ctrlY + u * u * latestHome.y;
        const groundY = startY + dy * u;
        const elevation = Math.max(0, groundY - y);
        const size = startSize + (latestHome.size - startSize) * u;
        setActorFootPosition(x, y, elevation, size, u < 0.78);
      },
      onComplete: () => {
        activeTweensRef.current.delete(tween);
        if (runIdRef.current !== runId) return;
        setActorFootPosition(latestHome.x, latestHome.y, 0, latestHome.size, false);
        driver?.setFacing(0);
        driver?.tuckIn();
        window.setTimeout(() => {
          if (runIdRef.current !== runId) return;
          activeRef.current = false;
          modeRef.current = "idle";
          phaseRef.current = "idle";
          if (actorWrapRef.current) actorWrapRef.current.style.opacity = "0";
          if (shadowRef.current) shadowRef.current.style.opacity = "0";
          driverRef.current?.resetIdle();
          setSprinting(false);
        }, 240);
      },
    });
    activeTweensRef.current.add(tween);
  }, [cancelWander, clearTurnBurstTimer, killFlightTweens, setActorFootPosition]);

  const startSprint = useCallback(() => {
    if (!effectiveCanSprint || !pageVisible || prefersReducedMotion()) return;
    if (modeRef.current !== "idle") return;
    const wordmarkHost = document.querySelector<HTMLElement>('[data-moki-wordmark-home="true"]');
    if (!wordmarkHost) return;
    const home = getWordmarkDockTarget(wordmarkHost);
    const initialRunway = getSprintRunway(wordmarkHost);
    if (!home || !initialRunway) return;

    const runId = ++runIdRef.current;
    activeRef.current = true;
    modeRef.current = "sprint";
    phaseRef.current = "outbound";
    setSprinting(true);
    setInteractive(true);
    setBubbleVisible(false);

    // 第 0 帧精准接管左上角 o 槽位，随后小跳起步并点燃脚底火焰！
    setActorFootPosition(home.x, home.y, 0, home.size, false);
    setFlameFootPosition(home.x, home.y, 1, initialRunway.size);
    if (actorWrapRef.current) actorWrapRef.current.style.opacity = "1";
    driverRef.current?.takeOff(0);

    const launchProxy = { u: 0 };
    const launchTween = gsap.to(launchProxy, {
      u: 1,
      duration: 0.2,
      ease: "power2.out",
      onUpdate: () => {
        if (runIdRef.current !== runId) return;
        const u = launchProxy.u;
        const elevation = Math.sin(u * Math.PI) * 14;
        const size = home.size + (initialRunway.size - home.size) * u;
        const y = home.y + (initialRunway.y - home.y) * u - elevation;
        setActorFootPosition(home.x, y, elevation, size, true);
      },
      onComplete: () => {
        activeTweensRef.current.delete(launchTween);
        if (runIdRef.current !== runId || modeRef.current !== "sprint") return;
        setFlameActive(true);

        const runLeg = (dir: -1 | 1) => {
          if (runIdRef.current !== runId || modeRef.current !== "sprint") return;
          const hostEl = document.querySelector<HTMLElement>('[data-moki-wordmark-home="true"]');
          const runway = hostEl ? getSprintRunway(hostEl) : initialRunway;
          if (!runway) {
            cancelWander();
            return;
          }
          const fromX = Math.max(runway.leftX, Math.min(runway.rightX, posRef.current.x));
          const targetX = dir === 1 ? runway.rightX : runway.leftX;
          const distance = Math.abs(targetX - fromX);
          const duration = Math.max(0.55, Math.min(1.65, distance / 140));

          driverRef.current?.sprint(dir);
          setFlameFootPosition(fromX, runway.y, dir, runway.size);

          const legProxy = { x: fromX };
          const legTween = gsap.to(legProxy, {
            x: targetX,
            duration,
            ease: "sine.inOut",
            onUpdate: () => {
              if (runIdRef.current !== runId || modeRef.current !== "sprint") return;
              setActorFootPosition(legProxy.x, runway.y, 0, runway.size, true);
              setFlameFootPosition(legProxy.x, runway.y, dir, runway.size);
            },
            onComplete: () => {
              activeTweensRef.current.delete(legTween);
              if (runIdRef.current !== runId || modeRef.current !== "sprint") return;
              triggerTurnBurst();
              runLeg(dir === 1 ? -1 : 1);
            },
          });
          activeTweensRef.current.add(legTween);
        };

        runLeg(1);
      },
    });
    activeTweensRef.current.add(launchTween);
  }, [effectiveCanSprint, pageVisible, cancelWander, setActorFootPosition, setFlameFootPosition, triggerTurnBurst]);

  const recallSprint = useCallback(() => {
    onRecallSprintRef.current?.();
    if (modeRef.current === "sprint") {
      stopSprintGracefully();
    }
  }, [stopSprintGracefully]);

  // 根据未读通知状态自动启动或平滑停止原地火焰奔跑
  useEffect(() => {
    if (sprintAlert && effectiveCanSprint && pageVisible && !wandering && modeRef.current === "idle") {
      const raf = window.requestAnimationFrame(() => startSprint());
      return () => window.cancelAnimationFrame(raf);
    }
    if (!sprintAlert && modeRef.current === "sprint") {
      stopSprintGracefully();
    }
    return undefined;
  }, [sprintAlert, effectiveCanSprint, pageVisible, wandering, startSprint, stopSprintGracefully]);

  /** 点击 Moki：在火焰奔跑期间召回休息；在输入框招手期间开心原地蹦一下并切换标语。 */
  const handleActorClick = useCallback(() => {
    if (!activeRef.current) return;
    if (modeRef.current === "sprint") {
      recallSprint();
      return;
    }
    if (phaseRef.current !== "dwelling") return;
    const runId = runIdRef.current;
    const driver = driverRef.current;
    const { x, y, size } = posRef.current;

    const nextSlogan = pickNextMokiGreeting().slogan;
    setBubbleText(nextSlogan);
    requestAnimationFrame(() => positionBubbleNearActor(x, y, size));

    // 原地开心小跳一下再继续招手
    driver?.takeOff(1);
    const proxy = { u: 0 };
    const tween = gsap.to(proxy, {
      u: 1,
      duration: 0.38,
      ease: "power1.inOut",
      onUpdate: () => {
        if (runIdRef.current !== runId) return;
        const elevation = Math.sin(proxy.u * Math.PI) * 32;
        setActorFootPosition(x, y - elevation, elevation, size, true);
      },
      onComplete: () => {
        activeTweensRef.current.delete(tween);
        if (runIdRef.current !== runId) return;
        setActorFootPosition(x, y, 0, size, true);
        driver?.land();
        bumpCard(currentPerchElRef.current);
        window.setTimeout(() => {
          if (runIdRef.current === runId && phaseRef.current === "dwelling") {
            driver?.wave();
          }
        }, 240);
      },
    });
    activeTweensRef.current.add(tween);

    // 延长停留时间，方便用户多互动两下
    clearDwellTimer();
    dwellTimerRef.current = window.setTimeout(() => {
      dwellTimerRef.current = null;
      dwellFinishRef.current?.();
    }, 2400);
  }, [bumpCard, clearDwellTimer, positionBubbleNearActor, recallSprint, setActorFootPosition]);

  const triggerWander = useCallback(() => {
    if (!canWander) return;

    // 若正在带火奔跑，点击左上角字标先温柔召回它回槽位休息
    if (modeRef.current === "sprint") {
      recallSprint();
      return;
    }

    // 若正在外面招手，再次点击左上角 Logo 温柔召唤它提前跳回家
    if (activeRef.current) {
      if (phaseRef.current === "dwelling" && dwellFinishRef.current) {
        clearDwellTimer();
        dwellFinishRef.current();
      }
      return;
    }

    const wordmarkHost = document.querySelector<HTMLElement>('[data-moki-wordmark-home="true"]');
    if (!wordmarkHost) return;
    const home = getWordmarkDockTarget(wordmarkHost);
    if (!home) return;

    // 尊重系统「减弱动态效果」：不飞行，仅在 Logo 旁温和弹出品牌问候气泡
    if (prefersReducedMotion()) {
      clearReducedTimer();
      const slogan = pickNextMokiGreeting().slogan;
      setBubbleText(slogan);
      setBubbleVisible(true);
      requestAnimationFrame(() => {
        const bubbleEl = bubbleRef.current;
        if (!bubbleEl) return;
        bubbleEl.style.left = `${Math.max(16, home.x - 16)}px`;
        bubbleEl.style.top = `${home.y + 14}px`;
      });
      reducedTimerRef.current = window.setTimeout(() => {
        setBubbleVisible(false);
        reducedTimerRef.current = null;
      }, 2800);
      return;
    }

    const runId = ++runIdRef.current;
    activeRef.current = true;
    modeRef.current = "wander";
    phaseRef.current = "outbound";
    setWandering(true);
    setInteractive(false);
    setBubbleVisible(false);

    const { outbound, returnHop } = planWanderRoute(wordmarkHost, document);

    void (async () => {
      // 第 0 帧：精确锚定在左上角 M _ k i 的 o 槽位，无缝接管
      setActorFootPosition(home.x, home.y, 0, home.size, false);
      if (actorWrapRef.current) actorWrapRef.current.style.opacity = "1";
      driverRef.current?.resetIdle();

      if (!(await sleep(50, runId))) return;

      // 去程：依次跳过侧栏卡片、主内容区卡片，最终翻滚落到输入框顶部
      for (const stop of outbound) {
        const rect = stop.element.getBoundingClientRect();
        if (rect.width <= 0 || rect.height <= 0) continue;
        const targetX = rect.left + rect.width * stop.anchorRatioX;
        const targetY =
          stop.element.getAttribute("data-moki-perch") === "sidebar-ledge"
            ? rect.top + 1
            : rect.top + 3;

        const landed = await hopToPoint(
          targetX,
          targetY,
          stop.targetSize,
          stop.jumpStyle,
          stop.arcLiftPx ?? 88,
          runId,
          stop.element,
          true,
        );
        if (!landed) return;
        currentPerchElRef.current = stop.element;

        if (!(await sleep(220, runId))) return;

        if (stop.action === "peek") {
          driverRef.current?.peek();
          if (!(await sleep(stop.dwellMs, runId))) return;
        } else if (stop.action === "wave") {
          phaseRef.current = "dwelling";
          setInteractive(true);
          driverRef.current?.wave();
          const slogan = pickNextMokiGreeting().slogan;
          setBubbleText(slogan);
          requestAnimationFrame(() => {
            if (runIdRef.current !== runId) return;
            positionBubbleNearActor(targetX, targetY, stop.targetSize);
            setBubbleVisible(true);
          });

          // 等待停留结束（可被点击 Moki 延长，或被点击左上角 Logo 提前召回）
          const finishedDwell = await new Promise<boolean>((resolve) => {
            const done = () => {
              if (dwellFinishRef.current === done) dwellFinishRef.current = null;
              clearDwellTimer();
              resolve(runIdRef.current === runId);
            };
            dwellFinishRef.current = done;
            dwellTimerRef.current = window.setTimeout(done, stop.dwellMs);
          });
          setInteractive(false);
          setBubbleVisible(false);
          if (!finishedDwell) return;
          if (!(await sleep(180, runId))) return;
        } else {
          if (!(await sleep(stop.dwellMs, runId))) return;
        }
      }

      // 回程：经由中间踏板优雅跳回左上角 M _ k i
      phaseRef.current = "returning";
      currentPerchElRef.current = null;
      if (returnHop) {
        const rect = returnHop.element.getBoundingClientRect();
        if (rect.width > 0 && rect.height > 0) {
          const midOk = await hopToPoint(
            rect.left + rect.width * returnHop.anchorRatioX,
            rect.top + 3,
            returnHop.targetSize,
            returnHop.jumpStyle,
            returnHop.arcLiftPx ?? 88,
            runId,
            returnHop.element,
            true,
          );
          if (!midOk) return;
          if (!(await sleep(160, runId))) return;
        }
      }

      // 实时复测 Logo 坐标，确保丝滑钻回 o 槽位
      const latestHome = getWordmarkDockTarget(wordmarkHost) ?? home;
      const homeOk = await hopToPoint(
        latestHome.x,
        latestHome.y,
        latestHome.size,
        0,
        72,
        runId,
        null,
        false,
      );
      if (!homeOk) return;

      // 软糯归位抖动后无痕交还给 MokiWordmark
      driverRef.current?.tuckIn();
      if (!(await sleep(320, runId))) return;

      if (runIdRef.current !== runId) return;
      activeRef.current = false;
      modeRef.current = "idle";
      phaseRef.current = "idle";
      if (actorWrapRef.current) actorWrapRef.current.style.opacity = "0";
      if (shadowRef.current) shadowRef.current.style.opacity = "0";
      driverRef.current?.resetIdle();
      setWandering(false);
    })();
  }, [canWander, clearDwellTimer, clearReducedTimer, hopToPoint, positionBubbleNearActor, recallSprint, setActorFootPosition, sleep]);

  const contextValue = useMemo<MokiWanderContextValue>(
    () => ({ wandering, sprinting, triggerWander, cancelWander, recallSprint }),
    [wandering, sprinting, triggerWander, cancelWander, recallSprint],
  );

  const actorAriaLabel = sprinting
    ? "有未读通知，点击喊 Moki 回槽位休息"
    : interactive
      ? "点击和 Moki 互动"
      : undefined;

  return (
    <MokiWanderContext.Provider value={contextValue}>
      {children}
      <div
        aria-hidden={!bubbleVisible && !sprinting}
        className={styles.stage}
        data-moki-sprint={sprinting ? "active" : "idle"}
        data-moki-wander-stage={wandering || sprinting ? "active" : "idle"}
      >
        <div className={styles.shadow} ref={shadowRef} />
        <div
          aria-hidden="true"
          className={styles.flame_wrap}
          data-active={flameActive ? "true" : "false"}
          data-turn-burst={turnBurst ? "true" : "false"}
          ref={flameWrapRef}
        >
          <MokiFootFlames idPrefix={flameIdPrefix} />
        </div>
        <div
          aria-label={actorAriaLabel}
          className={styles.actor_wrap}
          data-interactive={interactive}
          onClick={handleActorClick}
          ref={actorWrapRef}
          role={interactive ? "button" : undefined}
          tabIndex={interactive ? 0 : undefined}
          title={sprinting ? "有新通知！点我回槽位休息" : undefined}
          onKeyDown={(event) => {
            if (interactive && (event.key === "Enter" || event.key === " ")) {
              event.preventDefault();
              handleActorClick();
            }
          }}
        >
          <MokiSkeletalRig className={styles.rig_svg} ref={rigRefs} />
        </div>
        <div
          aria-live="polite"
          className={styles.bubble}
          data-visible={bubbleVisible}
          ref={bubbleRef}
          role="status"
        >
          <span className={styles.bubble_dot} />
          <span>{bubbleText}</span>
        </div>
      </div>
    </MokiWanderContext.Provider>
  );
}
