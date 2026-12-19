import gsap from "gsap";
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { pickNextMokiGreeting } from "../MokiBrand/greetings";
import { GsapSkeletalMokiDriver } from "./GsapSkeletalMokiDriver";
import { MokiSkeletalRig } from "./MokiSkeletalRig";
import { getWordmarkDockTarget, planWanderRoute } from "./routePlanner";
import {
  WORDMARK_SLOT_METRICS,
  type JumpStyle,
  type MokiActorDriver,
  type MokiRigRefs,
} from "./types";
import styles from "./index.module.scss";

export interface MokiWanderContextValue {
  wandering: boolean;
  triggerWander: () => void;
  cancelWander: () => void;
}

const noop = () => undefined;

const MokiWanderContext = createContext<MokiWanderContextValue>({
  wandering: false,
  triggerWander: noop,
  cancelWander: noop,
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

export function MokiWanderProvider({
  children,
  canWander = true,
}: Readonly<{
  children: ReactNode;
  /** 当侧栏展开且无全屏模态弹窗遮挡时允许巡游；切换为 false 时自动安全归位。 */
  canWander?: boolean;
}>) {
  const [wandering, setWandering] = useState(false);
  const [interactive, setInteractive] = useState(false);
  const [bubbleText, setBubbleText] = useState("");
  const [bubbleVisible, setBubbleVisible] = useState(false);

  const rigRefs = useRef<MokiRigRefs | null>(null);
  const driverRef = useRef<MokiActorDriver | null>(null);
  const actorWrapRef = useRef<HTMLDivElement>(null);
  const shadowRef = useRef<HTMLDivElement>(null);
  const bubbleRef = useRef<HTMLDivElement>(null);

  const posRef = useRef({ x: 0, y: 0, size: 28 });
  const runIdRef = useRef(0);
  const activeRef = useRef(false);
  const phaseRef = useRef<"idle" | "outbound" | "dwelling" | "returning">("idle");
  const dwellFinishRef = useRef<(() => void) | null>(null);
  const dwellTimerRef = useRef<number | null>(null);
  const reducedTimerRef = useRef<number | null>(null);
  const bumpedElsRef = useRef<Set<HTMLElement>>(new Set());
  const activeTweensRef = useRef<Set<gsap.core.Tween>>(new Set());
  const currentPerchElRef = useRef<HTMLElement | null>(null);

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
    phaseRef.current = "idle";
    currentPerchElRef.current = null;
    clearDwellTimer();
    clearReducedTimer();
    dwellFinishRef.current = null;
    killFlightTweens();
    clearCardBumps();
    driverRef.current?.resetIdle();
    driverRef.current?.setFacing(0);
    driverRef.current?.setLook(0, 0);
    if (actorWrapRef.current) actorWrapRef.current.style.opacity = "0";
    if (shadowRef.current) shadowRef.current.style.opacity = "0";
    setInteractive(false);
    setBubbleVisible(false);
    setWandering(false);
  }, [clearCardBumps, clearDwellTimer, clearReducedTimer, killFlightTweens]);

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

  // 巡游期间监听全局鼠标移动，驱动 Moki 眼睛实时跟随光标
  useEffect(() => {
    if (!wandering) return undefined;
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
  }, [wandering]);

  // 组件卸载时彻底清理所有补间与定时器
  useEffect(() => () => {
    cancelWander();
  }, [cancelWander]);

  // 侧栏收起、弹窗打开、窗口缩放或页面切后台时立即安全归位
  useEffect(() => {
    if (!canWander && activeRef.current) {
      cancelWander();
    }
  }, [canWander, cancelWander]);

  useEffect(() => {
    if (!wandering) return undefined;
    const onResize = () => cancelWander();
    const onVisibility = () => {
      if (document.visibilityState === "hidden") cancelWander();
    };
    window.addEventListener("resize", onResize);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      window.removeEventListener("resize", onResize);
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [wandering, cancelWander]);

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

  /** 在输入框上招手打招呼期间点击 Moki：开心原地蹦一下并切换一条新的品牌广告语！ */
  const handleActorClick = useCallback(() => {
    if (!activeRef.current || phaseRef.current !== "dwelling") return;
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
  }, [bumpCard, clearDwellTimer, positionBubbleNearActor, setActorFootPosition]);

  const triggerWander = useCallback(() => {
    if (!canWander) return;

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
      phaseRef.current = "idle";
      if (actorWrapRef.current) actorWrapRef.current.style.opacity = "0";
      if (shadowRef.current) shadowRef.current.style.opacity = "0";
      driverRef.current?.resetIdle();
      setWandering(false);
    })();
  }, [canWander, clearDwellTimer, clearReducedTimer, hopToPoint, positionBubbleNearActor, setActorFootPosition, sleep]);

  const contextValue = useMemo<MokiWanderContextValue>(
    () => ({ wandering, triggerWander, cancelWander }),
    [wandering, triggerWander, cancelWander],
  );

  return (
    <MokiWanderContext.Provider value={contextValue}>
      {children}
      <div aria-hidden={!bubbleVisible} className={styles.stage} data-moki-wander-stage={wandering ? "active" : "idle"}>
        <div className={styles.shadow} ref={shadowRef} />
        <div
          aria-label={interactive ? "点击和 Moki 互动" : undefined}
          className={styles.actor_wrap}
          data-interactive={interactive}
          onClick={handleActorClick}
          ref={actorWrapRef}
          role={interactive ? "button" : undefined}
          tabIndex={interactive ? 0 : undefined}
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
