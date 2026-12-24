export type JumpStyle = 0 | 1 | 2; // 0: air_hop, 1: air_leap, 2: air_flip
export type FacingDir = -1 | 0 | 1;

export interface SprintRunway {
  leftX: number;
  rightX: number;
  y: number;
  size: number;
}

export interface WordmarkDockTarget {
  x: number;
  y: number;
  size: number;
}

export interface WanderStop {
  element: HTMLElement;
  anchorRatioX: number;
  action: "peek" | "wave" | "pause";
  dwellMs: number;
  targetSize: number;
  jumpStyle: JumpStyle;
  arcLiftPx?: number;
}

export interface MokiRigRefs {
  root: SVGGElement;
  flipPivot: SVGGElement;
  facingPivot: SVGGElement;
  upperBody: SVGGElement;
  faceRig: SVGGElement;
  faceLookLayer: SVGGElement;
  eyesDefault: SVGGElement;
  eyeLeftDefault: SVGGElement;
  eyeRightDefault: SVGGElement;
  eyesHappy: SVGGElement;
  eyesSquint: SVGGElement;
  eyesSleep: SVGGElement;
  blushLayer: SVGGElement;
  armLeft: SVGGElement;
  armRight: SVGGElement;
  footLeft: SVGGElement;
  footRight: SVGGElement;
  fxSparkles: SVGGElement;
  fxQuestionMark: SVGGElement;
  fxWaveLines: SVGGElement;
}

/**
 * 角色状态机驱动契约：与 Rive `MokiWander` / `MokiState` 一一对应。
 * 当前默认使用零水印 GSAP 骨骼矢量引擎；未来若有无水印 `MokiMascot.riv`，实现此接口即可热插替换。
 */
export interface MokiActorDriver {
  setLook(lookX: number, lookY: number): void;
  setFacing(facing: number): void;
  crouch(): void;
  takeOff(style: JumpStyle): void;
  land(): void;
  peek(): void;
  wave(): void;
  tuckIn(): void;
  resetIdle(): void;
  coverEyes(): void;
  peekPassword(): void;
  excitedBounce(): void;
  thinkSway(): void;
  sleepySway(): void;
  celebrateJump(): void;
  sprint(direction: -1 | 1): void;
  dispose(): void;
}

/** 精确对齐 Moki-wordmark.svg / Moki-wordmark-empty-slot.svg (424x190) 的 o 槽位锚点。 */
export const WORDMARK_SLOT_METRICS = {
  centerXRatio: 0.503538, // 213.5 / 424
  footBaselineYRatio: 0.806603, // 153.2546 / 190
  actorSizePerWordmarkWidth: 0.451838, // (111.7546 / 424) * (240 / 140)
  artboardFootRatioX: 120 / 240, // 0.5
  artboardFootRatioY: 200 / 240, // 0.833333
} as const;
