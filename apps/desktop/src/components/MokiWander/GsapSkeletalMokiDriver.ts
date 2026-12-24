import gsap from "gsap";
import type { JumpStyle, MokiActorDriver, MokiRigRefs } from "./types";

function clamp(v: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, v));
}

/**
 * 零水印 GSAP 骨骼驱动引擎，严格对齐 `MokiMascot` / `MokiWander` 的 10 态动作、独立眨眼层与实时眼神跟随。
 */
export class GsapSkeletalMokiDriver implements MokiActorDriver {
  private readonly refs: MokiRigRefs;
  private poseTl: gsap.core.Timeline | null = null;
  private readonly blinkTl: gsap.core.Timeline;
  private readonly quickLookX: gsap.QuickToFunc;
  private readonly quickLookY: gsap.QuickToFunc;
  private readonly quickFacingRot: gsap.QuickToFunc;
  private readonly quickFacingX: gsap.QuickToFunc;

  constructor(refs: MokiRigRefs) {
    this.refs = refs;

    // 锚定各关节原点，确保挤压、翻滚、挥手、眨眼零偏移。
    gsap.set(refs.root, { svgOrigin: "120 200", scaleX: 1, scaleY: 1, x: 0, y: 0 });
    gsap.set(refs.flipPivot, { svgOrigin: "120 135", rotation: 0 });
    gsap.set(refs.facingPivot, { svgOrigin: "120 135", rotation: 0, x: 0 });
    gsap.set(refs.upperBody, { svgOrigin: "120 135", rotation: 0, y: 0 });
    gsap.set(refs.faceRig, { x: 0, y: 0 });
    gsap.set(refs.faceLookLayer, { x: 0, y: 0 });
    gsap.set(refs.armLeft, { svgOrigin: "69.5 132", rotation: 15, x: 0, y: 0 });
    gsap.set(refs.armRight, { svgOrigin: "170.5 132", rotation: -14, x: 0, y: 0 });
    gsap.set(refs.footLeft, { svgOrigin: "98 172", rotation: 0, x: 0, y: 0 });
    gsap.set(refs.footRight, { svgOrigin: "142 172", rotation: 0, x: 0, y: 0 });
    gsap.set(refs.eyeLeftDefault, { svgOrigin: "103.09 114.5", scaleY: 1 });
    gsap.set(refs.eyeRightDefault, { svgOrigin: "139.42 114.5", scaleY: 1 });
    gsap.set(refs.fxSparkles, { svgOrigin: "120 45", opacity: 0, scale: 0.6 });
    gsap.set(refs.fxQuestionMark, { svgOrigin: "194 58", opacity: 0, scale: 0.7, y: 0 });
    gsap.set(refs.fxWaveLines, { svgOrigin: "34 60", opacity: 0, scale: 0.85, rotation: 0 });

    this.quickLookX = gsap.quickTo(refs.faceLookLayer, "x", { duration: 0.22, ease: "power2.out" });
    this.quickLookY = gsap.quickTo(refs.faceLookLayer, "y", { duration: 0.22, ease: "power2.out" });
    this.quickFacingRot = gsap.quickTo(refs.facingPivot, "rotation", { duration: 0.24, ease: "power2.out" });
    this.quickFacingX = gsap.quickTo(refs.facingPivot, "x", { duration: 0.24, ease: "power2.out" });

    // 独立并行眨眼层（单眨 + 灵动双眨节奏，与动作层完全正交）
    this.blinkTl = gsap.timeline({ repeat: -1 });
    this.blinkTl
      .to([refs.eyeLeftDefault, refs.eyeRightDefault], { scaleY: 0.08, duration: 0.07, ease: "power2.in" }, 1.45)
      .to([refs.eyeLeftDefault, refs.eyeRightDefault], { scaleY: 1, duration: 0.09, ease: "power2.out" }, 1.53)
      .to([refs.eyeLeftDefault, refs.eyeRightDefault], { scaleY: 0.08, duration: 0.065, ease: "power2.in" }, 3.1)
      .to([refs.eyeLeftDefault, refs.eyeRightDefault], { scaleY: 1, duration: 0.075, ease: "power2.out" }, 3.17)
      .to([refs.eyeLeftDefault, refs.eyeRightDefault], { scaleY: 0.1, duration: 0.065, ease: "power2.in" }, 3.26)
      .to([refs.eyeLeftDefault, refs.eyeRightDefault], { scaleY: 1, duration: 0.09, ease: "power2.out" }, 3.33)
      .to({}, { duration: 0.55 });

    this.resetIdle();
  }

  private setEyes(mode: "default" | "happy" | "squint" | "sleep"): void {
    const { eyesDefault, eyesHappy, eyesSquint, eyesSleep } = this.refs;
    gsap.set(eyesDefault, { opacity: mode === "default" ? 1 : 0 });
    gsap.set(eyesHappy, { opacity: mode === "happy" ? 1 : 0 });
    gsap.set(eyesSquint, { opacity: mode === "squint" ? 1 : 0 });
    gsap.set(eyesSleep, { opacity: mode === "sleep" ? 1 : 0 });
  }

  private clearFx(): void {
    const { fxSparkles, fxQuestionMark, fxWaveLines } = this.refs;
    gsap.set([fxSparkles, fxQuestionMark, fxWaveLines], { opacity: 0 });
  }

  private replacePose(): gsap.core.Timeline {
    this.poseTl?.kill();
    const tl = gsap.timeline();
    this.poseTl = tl;
    return tl;
  }

  public setLook(lookX: number, lookY: number): void {
    this.quickLookX(clamp(lookX, -1, 1) * 8.5);
    this.quickLookY(clamp(lookY, -1, 1) * 5.5);
  }

  public setFacing(facing: number): void {
    const f = clamp(facing, -1, 1);
    this.quickFacingRot(f * 6.5);
    this.quickFacingX(f * 3);
  }

  public resetIdle(): void {
    const r = this.refs;
    const tl = this.replacePose();
    this.setEyes("default");
    this.clearFx();

    gsap.set(r.flipPivot, { rotation: 0 });
    tl.to(r.root, { scaleX: 1, scaleY: 1, duration: 0.16, ease: "power2.out" }, 0)
      .to(r.upperBody, { y: 0, rotation: 0, duration: 0.16, ease: "power2.out" }, 0)
      .to(r.faceRig, { x: 0, y: 0, duration: 0.16, ease: "power2.out" }, 0)
      .to(r.armLeft, { x: 0, y: 0, rotation: 15, duration: 0.18, ease: "power2.out" }, 0)
      .to(r.armRight, { x: 0, y: 0, rotation: -14, duration: 0.18, ease: "power2.out" }, 0)
      .to(r.footLeft, { x: 0, y: 0, rotation: 0, duration: 0.16, ease: "power2.out" }, 0)
      .to(r.footRight, { x: 0, y: 0, rotation: 0, duration: 0.16, ease: "power2.out" }, 0)
      .to(r.blushLayer, { opacity: 0, duration: 0.18 }, 0);

    // 接续 3 秒呼吸软糯轻晃循环
    const breath = gsap.timeline({ repeat: -1, yoyo: true });
    breath
      .to(r.root, { scaleX: 0.985, scaleY: 1.028, duration: 1.45, ease: "sine.inOut" }, 0)
      .to(r.upperBody, { y: -1.6, rotation: 1.2, duration: 1.45, ease: "sine.inOut" }, 0)
      .to(r.armLeft, { rotation: 10.5, duration: 1.45, ease: "sine.inOut" }, 0)
      .to(r.armRight, { rotation: -9.8, duration: 1.45, ease: "sine.inOut" }, 0);
    tl.add(breath, 0.16);
  }

  public crouch(): void {
    const r = this.refs;
    const tl = this.replacePose();
    this.setEyes("squint");
    this.clearFx();

    gsap.set(r.flipPivot, { rotation: 0 });
    tl.to(r.root, { scaleX: 1.15, scaleY: 0.83, duration: 0.16, ease: "power2.out" }, 0)
      .to(r.upperBody, { y: 6, rotation: 0, duration: 0.16, ease: "power2.out" }, 0)
      .to(r.faceRig, { x: 0, y: 4, duration: 0.16, ease: "power2.out" }, 0)
      .to(r.armLeft, { x: 0, y: 0, rotation: 32, duration: 0.16, ease: "power2.out" }, 0)
      .to(r.armRight, { x: 0, y: 0, rotation: -31, duration: 0.16, ease: "power2.out" }, 0)
      .to(r.footLeft, { x: -3.5, y: 0, rotation: 0, duration: 0.16, ease: "power2.out" }, 0)
      .to(r.footRight, { x: 3.5, y: 0, rotation: 0, duration: 0.16, ease: "power2.out" }, 0)
      .to(r.blushLayer, { opacity: 0, duration: 0.12 }, 0);
  }

  public takeOff(style: JumpStyle): void {
    const r = this.refs;
    const tl = this.replacePose();
    this.clearFx();
    gsap.set(r.flipPivot, { rotation: 0 });

    if (style === 0) {
      // air_hop：轻快小跳拉伸
      this.setEyes("default");
      tl.to(r.root, { scaleX: 0.89, scaleY: 1.15, duration: 0.13, ease: "power2.out" }, 0)
        .to(r.root, { scaleX: 0.95, scaleY: 1.06, duration: 0.24, ease: "sine.inOut" }, 0.13)
        .to(r.upperBody, { y: -4, rotation: 0, duration: 0.15, ease: "power2.out" }, 0)
        .to(r.faceRig, { x: 0, y: -3.5, duration: 0.16, ease: "power2.out" }, 0)
        .to(r.armLeft, { x: 0, y: -2, rotation: 84, duration: 0.15, ease: "back.out(1.4)" }, 0)
        .to(r.armRight, { x: 0, y: -2, rotation: -84, duration: 0.15, ease: "back.out(1.4)" }, 0)
        .to(r.footLeft, { x: 0, y: -6, rotation: 14, duration: 0.16, ease: "power2.out" }, 0)
        .to(r.footRight, { x: 0, y: -4.5, rotation: -12, duration: 0.16, ease: "power2.out" }, 0)
        .to(r.blushLayer, { opacity: 0.18, duration: 0.14 }, 0);
      return;
    }

    if (style === 1) {
      // air_leap：欢快大跳 + 笑眼 + 腮红 + 双星闪
      this.setEyes("happy");
      tl.to(r.root, { scaleX: 0.85, scaleY: 1.19, duration: 0.14, ease: "power2.out" }, 0)
        .to(r.root, { scaleX: 0.93, scaleY: 1.08, duration: 0.3, ease: "sine.inOut" }, 0.14)
        .to(r.upperBody, { y: -6, rotation: 0, duration: 0.16, ease: "power2.out" }, 0)
        .to(r.faceRig, { x: 0, y: -5, duration: 0.16, ease: "power2.out" }, 0)
        .to(r.armLeft, { x: -2, y: -8, rotation: 128, duration: 0.18, ease: "back.out(1.5)" }, 0)
        .to(r.armRight, { x: 2, y: -8, rotation: -128, duration: 0.18, ease: "back.out(1.5)" }, 0)
        .to(r.footLeft, { x: 0, y: -8, rotation: 18, duration: 0.18, ease: "power2.out" }, 0)
        .to(r.footRight, { x: 0, y: -8, rotation: -18, duration: 0.18, ease: "power2.out" }, 0)
        .to(r.blushLayer, { opacity: 0.36, duration: 0.16 }, 0)
        .fromTo(
          r.fxSparkles,
          { opacity: 0, scale: 0.45, rotation: -12 },
          { opacity: 1, scale: 1.08, rotation: 8, duration: 0.22, ease: "back.out(2)" },
          0.04,
        )
        .to(r.fxSparkles, { opacity: 0.85, scale: 0.96, duration: 0.22 }, 0.26);
      return;
    }

    // air_flip：绕质心 (120, 135) 360° 空中翻滚 + 星星闪烁
    this.setEyes("happy");
    tl.to(r.root, { scaleX: 0.94, scaleY: 1.07, duration: 0.12, ease: "power2.out" }, 0)
      .to(r.root, { scaleX: 1.04, scaleY: 0.94, duration: 0.18, ease: "sine.inOut" }, 0.12)
      .to(r.root, { scaleX: 0.94, scaleY: 1.06, duration: 0.18, ease: "sine.inOut" }, 0.3)
      .fromTo(
        r.flipPivot,
        { rotation: 0 },
        { rotation: 360, duration: 0.48, ease: "power2.inOut" },
        0,
      )
      .to(r.upperBody, { y: -1, rotation: 0, duration: 0.14 }, 0)
      .to(r.faceRig, { x: 0, y: -1.5, duration: 0.14 }, 0)
      .to(r.armLeft, { x: -1, y: -5, rotation: 102, duration: 0.14, ease: "power2.out" }, 0)
      .to(r.armRight, { x: 1, y: -5, rotation: -102, duration: 0.14, ease: "power2.out" }, 0)
      .to(r.footLeft, { x: 2, y: -8, rotation: 16, duration: 0.14 }, 0)
      .to(r.footRight, { x: -2, y: -8, rotation: -16, duration: 0.14 }, 0)
      .to(r.blushLayer, { opacity: 0.38, duration: 0.14 }, 0)
      .fromTo(
        r.fxSparkles,
        { opacity: 0, scale: 0.5 },
        { opacity: 1, scale: 1.08, duration: 0.18, ease: "back.out(2)" },
        0.06,
      )
      .to(r.fxSparkles, { opacity: 0, scale: 0.7, duration: 0.18 }, 0.32);
  }

  public land(): void {
    const r = this.refs;
    const tl = this.replacePose();
    this.clearFx();
    this.setEyes("squint");

    gsap.set(r.flipPivot, { rotation: 0 });
    tl.to(r.root, { scaleX: 1.19, scaleY: 0.79, duration: 0.075, ease: "power3.out" }, 0)
      .to(r.root, { scaleX: 0.95, scaleY: 1.06, duration: 0.13, ease: "power2.out" }, 0.075)
      .to(r.root, { scaleX: 1.03, scaleY: 0.98, duration: 0.085, ease: "sine.inOut" }, 0.205)
      .to(r.root, { scaleX: 1, scaleY: 1, duration: 0.08, ease: "power2.out" }, 0.29)
      .to(r.upperBody, { y: 6, rotation: 0, duration: 0.075, ease: "power2.out" }, 0)
      .to(r.upperBody, { y: -1.5, duration: 0.13, ease: "power2.out" }, 0.075)
      .to(r.upperBody, { y: 0, duration: 0.16, ease: "power2.out" }, 0.205)
      .to(r.faceRig, { x: 0, y: 4.5, duration: 0.075 }, 0)
      .to(r.faceRig, { x: 0, y: 0, duration: 0.18, ease: "power2.out" }, 0.08)
      .to(r.armLeft, { x: 0, y: 0, rotation: 34, duration: 0.08, ease: "power2.out" }, 0)
      .to(r.armLeft, { rotation: 10, duration: 0.14, ease: "power2.out" }, 0.08)
      .to(r.armLeft, { rotation: 15, duration: 0.14, ease: "sine.out" }, 0.22)
      .to(r.armRight, { x: 0, y: 0, rotation: -34, duration: 0.08, ease: "power2.out" }, 0)
      .to(r.armRight, { rotation: -9, duration: 0.14, ease: "power2.out" }, 0.08)
      .to(r.armRight, { rotation: -14, duration: 0.14, ease: "sine.out" }, 0.22)
      .to(r.footLeft, { x: -4, y: 0, rotation: 0, duration: 0.075 }, 0)
      .to(r.footLeft, { x: 0, duration: 0.18, ease: "power2.out" }, 0.08)
      .to(r.footRight, { x: 4, y: 0, rotation: 0, duration: 0.075 }, 0)
      .to(r.footRight, { x: 0, duration: 0.18, ease: "power2.out" }, 0.08)
      .to(r.blushLayer, { opacity: 0, duration: 0.16 }, 0)
      .call(() => this.setEyes("default"), [], 0.1);
  }

  public peek(): void {
    const r = this.refs;
    const tl = this.replacePose();
    this.setEyes("default");
    this.clearFx();

    gsap.set(r.flipPivot, { rotation: 0 });
    tl.to(r.root, { scaleX: 0.98, scaleY: 1.03, duration: 0.2, ease: "power2.out" }, 0)
      .to(r.upperBody, { y: -0.6, rotation: -9.5, duration: 0.22, ease: "back.out(1.6)" }, 0)
      .to(r.faceRig, { x: 2.5, y: -1, duration: 0.2, ease: "power2.out" }, 0)
      .to(r.armLeft, { x: 0, y: 0, rotation: 5, duration: 0.2, ease: "power2.out" }, 0)
      .to(r.armRight, { x: 0, y: 0, rotation: -26, duration: 0.2, ease: "power2.out" }, 0)
      .to(r.footLeft, { x: 0, y: 0, rotation: 0, duration: 0.16 }, 0)
      .to(r.footRight, { x: 0, y: 0, rotation: 0, duration: 0.16 }, 0)
      .to(r.blushLayer, { opacity: 0.18, duration: 0.18 }, 0)
      .fromTo(
        r.fxQuestionMark,
        { opacity: 0, scale: 0.5, y: 6 },
        { opacity: 1, scale: 1.04, y: 0, duration: 0.24, ease: "back.out(2.2)" },
        0.04,
      );

    const bob = gsap.timeline({ repeat: -1, yoyo: true });
    bob
      .to(r.upperBody, { rotation: -12, y: -2, duration: 0.72, ease: "sine.inOut" }, 0)
      .to(r.fxQuestionMark, { y: -5.5, scale: 1.08, duration: 0.72, ease: "sine.inOut" }, 0);
    tl.add(bob, 0.24);
  }

  public wave(): void {
    const r = this.refs;
    const tl = this.replacePose();
    this.setEyes("happy");
    this.clearFx();

    gsap.set(r.flipPivot, { rotation: 0 });
    tl.to(r.root, { scaleX: 1, scaleY: 1, duration: 0.14, ease: "power2.out" }, 0)
      .to(r.upperBody, { y: -1.5, rotation: 6.6, duration: 0.2, ease: "back.out(1.6)" }, 0)
      .to(r.faceRig, { x: -1.5, y: -2, duration: 0.18, ease: "power2.out" }, 0)
      .to(r.armLeft, { x: -2, y: -10, rotation: 132, duration: 0.2, ease: "back.out(1.6)" }, 0)
      .to(r.armRight, { x: 0, y: 0, rotation: -22, duration: 0.2, ease: "power2.out" }, 0)
      .to(r.footLeft, { x: 0, y: -1.5, rotation: 3.5, duration: 0.16 }, 0)
      .to(r.footRight, { x: 0, y: 0, rotation: 0, duration: 0.16 }, 0)
      .to(r.blushLayer, { opacity: 0.44, duration: 0.2 }, 0)
      .fromTo(
        r.fxWaveLines,
        { opacity: 0, scale: 0.65, rotation: -8 },
        { opacity: 1, scale: 1, rotation: 0, duration: 0.18, ease: "back.out(2)" },
        0.08,
      );

    // 欢快招手往复循环 + 节拍小弹跳 + 挥手线同步脉冲
    const loop = gsap.timeline({ repeat: -1 });
    loop
      .to(r.armLeft, { rotation: 152, duration: 0.19, ease: "sine.inOut" }, 0)
      .to(r.armLeft, { rotation: 116, duration: 0.21, ease: "sine.inOut" }, 0.19)
      .to(r.armLeft, { rotation: 152, duration: 0.21, ease: "sine.inOut" }, 0.4)
      .to(r.armLeft, { rotation: 116, duration: 0.21, ease: "sine.inOut" }, 0.61)
      .to(r.armLeft, { rotation: 132, duration: 0.18, ease: "sine.inOut" }, 0.82)
      .to(r.root, { scaleX: 0.97, scaleY: 1.04, duration: 0.25, ease: "sine.inOut" }, 0)
      .to(r.root, { scaleX: 1.025, scaleY: 0.97, duration: 0.25, ease: "sine.inOut" }, 0.25)
      .to(r.root, { scaleX: 0.97, scaleY: 1.04, duration: 0.25, ease: "sine.inOut" }, 0.5)
      .to(r.root, { scaleX: 1, scaleY: 1, duration: 0.25, ease: "sine.inOut" }, 0.75)
      .to(r.upperBody, { rotation: 8.4, y: -3, duration: 0.25, ease: "sine.inOut" }, 0)
      .to(r.upperBody, { rotation: 5.2, y: -0.5, duration: 0.25, ease: "sine.inOut" }, 0.25)
      .to(r.upperBody, { rotation: 8.2, y: -3, duration: 0.25, ease: "sine.inOut" }, 0.5)
      .to(r.upperBody, { rotation: 6.6, y: -1.5, duration: 0.25, ease: "sine.inOut" }, 0.75)
      .to(r.fxWaveLines, { scale: 1.12, rotation: 5, duration: 0.2, ease: "sine.inOut" }, 0)
      .to(r.fxWaveLines, { scale: 0.88, rotation: -4, duration: 0.2, ease: "sine.inOut" }, 0.2)
      .to(r.fxWaveLines, { scale: 1.12, rotation: 5, duration: 0.2, ease: "sine.inOut" }, 0.4)
      .to(r.fxWaveLines, { scale: 0.9, rotation: -3, duration: 0.2, ease: "sine.inOut" }, 0.6)
      .to(r.fxWaveLines, { scale: 1, rotation: 0, duration: 0.2, ease: "sine.inOut" }, 0.8)
      .to(r.footLeft, { y: 0, duration: 0.25, ease: "sine.inOut" }, 0)
      .to(r.footLeft, { y: -2, duration: 0.25, ease: "sine.inOut" }, 0.25)
      .to(r.footLeft, { y: 0, duration: 0.25, ease: "sine.inOut" }, 0.5)
      .to(r.footLeft, { y: -1.5, duration: 0.25, ease: "sine.inOut" }, 0.75);
    tl.add(loop, 0.2);
  }

  public tuckIn(): void {
    const r = this.refs;
    const tl = this.replacePose();
    this.clearFx();
    this.setEyes("happy");

    gsap.set(r.flipPivot, { rotation: 0 });
    tl.to(r.root, { scaleX: 1.09, scaleY: 0.9, duration: 0.09, ease: "power2.out" }, 0)
      .to(r.root, { scaleX: 0.96, scaleY: 1.04, duration: 0.11, ease: "sine.inOut" }, 0.09)
      .to(r.root, { scaleX: 1.02, scaleY: 0.98, duration: 0.08, ease: "sine.inOut" }, 0.2)
      .to(r.root, { scaleX: 1, scaleY: 1, duration: 0.08, ease: "power2.out" }, 0.28)
      .to(r.upperBody, { y: 0, rotation: -3.5, duration: 0.1, ease: "sine.inOut" }, 0)
      .to(r.upperBody, { rotation: 2.5, duration: 0.11, ease: "sine.inOut" }, 0.1)
      .to(r.upperBody, { rotation: 0, duration: 0.12, ease: "power2.out" }, 0.21)
      .to(r.armLeft, { x: 0, y: 0, rotation: 13, duration: 0.14 }, 0)
      .to(r.armRight, { x: 0, y: 0, rotation: -13, duration: 0.14 }, 0)
      .to(r.footLeft, { x: 0, y: 0, rotation: 0, duration: 0.14 }, 0)
      .to(r.footRight, { x: 0, y: 0, rotation: 0, duration: 0.14 }, 0)
      .to(r.faceRig, { x: 0, y: 0, duration: 0.14 }, 0)
      .to(r.blushLayer, { opacity: 0, duration: 0.26 }, 0.06)
      .call(() => this.setEyes("default"), [], 0.2);
  }

  /** 密码输入时礼貌双手捂眼闭眼，不偷看用户密码。 */
  public coverEyes(): void {
    const r = this.refs;
    const tl = this.replacePose();
    this.clearFx();
    this.setEyes("sleep");

    gsap.set(r.flipPivot, { rotation: 0 });
    tl.to(r.root, { scaleX: 1.03, scaleY: 0.97, duration: 0.22, ease: "power2.out" }, 0)
      .to(r.upperBody, { y: 2, rotation: -3.5, duration: 0.24, ease: "power2.out" }, 0)
      .to(r.faceRig, { x: 0, y: 2, duration: 0.2 }, 0)
      .to(r.armLeft, { x: 18, y: -22, rotation: -128, duration: 0.26, ease: "back.out(1.4)" }, 0)
      .to(r.armRight, { x: -18, y: -22, rotation: 128, duration: 0.26, ease: "back.out(1.4)" }, 0)
      .to(r.footLeft, { x: 0, y: 0, rotation: 0, duration: 0.2 }, 0)
      .to(r.footRight, { x: 0, y: 0, rotation: 0, duration: 0.2 }, 0)
      .to(r.blushLayer, { opacity: 0.44, duration: 0.22 }, 0);

    const sway = gsap.timeline({ repeat: -1, yoyo: true });
    sway
      .to(r.upperBody, { rotation: 3.5, y: 1, duration: 1.35, ease: "sine.inOut" }, 0)
      .to(r.root, { scaleX: 1.01, scaleY: 0.99, duration: 1.35, ease: "sine.inOut" }, 0);
    tl.add(sway, 0.26);
  }

  /** 用户点开“显示密码”时，Moki 悄悄放下一只手斜着偷瞄一眼。 */
  public peekPassword(): void {
    const r = this.refs;
    const tl = this.replacePose();
    this.clearFx();
    this.setEyes("default");

    gsap.set(r.flipPivot, { rotation: 0 });
    tl.to(r.root, { scaleX: 0.99, scaleY: 1.02, duration: 0.2, ease: "power2.out" }, 0)
      .to(r.upperBody, { y: -1, rotation: 5.5, duration: 0.24, ease: "back.out(1.5)" }, 0)
      .to(r.faceRig, { x: 4, y: 0, duration: 0.2, ease: "power2.out" }, 0)
      .to(r.armLeft, { x: 4, y: -4, rotation: 22, duration: 0.24, ease: "power2.out" }, 0)
      .to(r.armRight, { x: -16, y: -17, rotation: 112, duration: 0.24, ease: "back.out(1.3)" }, 0)
      .to(r.footLeft, { x: 0, y: 0, rotation: 0, duration: 0.18 }, 0)
      .to(r.footRight, { x: 0, y: 0, rotation: 0, duration: 0.18 }, 0)
      .to(r.blushLayer, { opacity: 0.34, duration: 0.2 }, 0);
  }

  /** 鼠标悬停主登录按钮时的蓄力小雀跃，准备随时出发。 */
  public excitedBounce(): void {
    const r = this.refs;
    const tl = this.replacePose();
    this.clearFx();
    this.setEyes("happy");

    gsap.set(r.flipPivot, { rotation: 0 });
    tl.to(r.root, { scaleX: 1.08, scaleY: 0.91, duration: 0.14, ease: "power2.out" }, 0)
      .to(r.upperBody, { y: 2, rotation: 4, duration: 0.16, ease: "power2.out" }, 0)
      .to(r.faceRig, { x: 3, y: -1, duration: 0.16 }, 0)
      .to(r.armLeft, { x: -1, y: -5, rotation: 108, duration: 0.18, ease: "back.out(1.6)" }, 0)
      .to(r.armRight, { x: 1, y: -5, rotation: -108, duration: 0.18, ease: "back.out(1.6)" }, 0)
      .to(r.footLeft, { x: -1.5, y: 0, rotation: 0, duration: 0.16 }, 0)
      .to(r.footRight, { x: 1.5, y: 0, rotation: 0, duration: 0.16 }, 0)
      .to(r.blushLayer, { opacity: 0.38, duration: 0.16 }, 0)
      .fromTo(
        r.fxSparkles,
        { opacity: 0, scale: 0.55 },
        { opacity: 1, scale: 1.04, duration: 0.22, ease: "back.out(2)" },
        0.04,
      );

    const bounce = gsap.timeline({ repeat: -1, yoyo: true });
    bounce
      .to(r.root, { scaleX: 0.95, scaleY: 1.07, duration: 0.36, ease: "sine.inOut" }, 0)
      .to(r.upperBody, { y: -4, rotation: 6.5, duration: 0.36, ease: "sine.inOut" }, 0)
      .to(r.armLeft, { rotation: 126, duration: 0.36, ease: "sine.inOut" }, 0)
      .to(r.armRight, { rotation: -126, duration: 0.36, ease: "sine.inOut" }, 0)
      .to(r.fxSparkles, { scale: 0.92, rotation: 8, duration: 0.36, ease: "sine.inOut" }, 0);
    tl.add(bounce, 0.18);
  }

  /** 连接/启动中的沉思轻晃状态。 */
  public thinkSway(): void {
    const r = this.refs;
    const tl = this.replacePose();
    this.clearFx();
    this.setEyes("default");

    gsap.set(r.flipPivot, { rotation: 0 });
    tl.to(r.root, { scaleX: 1, scaleY: 1, duration: 0.18 }, 0)
      .to(r.upperBody, { y: 0, rotation: -5, duration: 0.22, ease: "power2.out" }, 0)
      .to(r.faceRig, { x: 0, y: -2, duration: 0.2 }, 0)
      .to(r.armLeft, { x: 6, y: -4, rotation: -35, duration: 0.24, ease: "power2.out" }, 0)
      .to(r.armRight, { x: 0, y: 0, rotation: -20, duration: 0.24, ease: "power2.out" }, 0)
      .to(r.footLeft, { x: 0, y: 0, rotation: 0, duration: 0.18 }, 0)
      .to(r.footRight, { x: 0, y: 0, rotation: 0, duration: 0.18 }, 0)
      .to(r.blushLayer, { opacity: 0.12, duration: 0.2 }, 0)
      .fromTo(
        r.fxSparkles,
        { opacity: 0, scale: 0.6 },
        { opacity: 0.72, scale: 0.9, duration: 0.28 },
        0.06,
      );

    const sway = gsap.timeline({ repeat: -1, yoyo: true });
    sway
      .to(r.upperBody, { rotation: 5, y: -2.5, duration: 1.15, ease: "sine.inOut" }, 0)
      .to(r.fxSparkles, { opacity: 0.35, scale: 1.05, rotation: 10, duration: 1.15, ease: "sine.inOut" }, 0);
    tl.add(sway, 0.24);
  }

  /** 放松小憩闭眼摇晃态（双手自然垂放，与密码捂眼明显区分）。 */
  public sleepySway(): void {
    const r = this.refs;
    const tl = this.replacePose();
    this.clearFx();
    this.setEyes("sleep");

    gsap.set(r.flipPivot, { rotation: 0 });
    tl.to(r.root, { scaleX: 1.03, scaleY: 0.96, duration: 0.24, ease: "power2.out" }, 0)
      .to(r.upperBody, { y: 1.5, rotation: -3.8, duration: 0.26, ease: "power2.out" }, 0)
      .to(r.faceRig, { x: 0, y: 1.5, duration: 0.22 }, 0)
      .to(r.armLeft, { x: 0, y: 0, rotation: 11, duration: 0.24, ease: "power2.out" }, 0)
      .to(r.armRight, { x: 0, y: 0, rotation: -11, duration: 0.24, ease: "power2.out" }, 0)
      .to(r.footLeft, { x: 0, y: 0, rotation: 0, duration: 0.2 }, 0)
      .to(r.footRight, { x: 0, y: 0, rotation: 0, duration: 0.2 }, 0)
      .to(r.blushLayer, { opacity: 0.22, duration: 0.24 }, 0);

    const sway = gsap.timeline({ repeat: -1, yoyo: true });
    sway
      .to(r.upperBody, { rotation: 3.8, y: 2.5, duration: 1.4, ease: "sine.inOut" }, 0)
      .to(r.root, { scaleX: 1.05, scaleY: 0.94, duration: 1.4, ease: "sine.inOut" }, 0);
    tl.add(sway, 0.26);
  }

  /** 点击 Moki 主角时的原地 360° 弹跳欢呼彩蛋，落地后回到开心招手。 */
  public celebrateJump(): void {
    const r = this.refs;
    const tl = this.replacePose();
    this.clearFx();
    this.setEyes("squint");

    gsap.set(r.flipPivot, { rotation: 0 });
    tl.to(r.root, { scaleX: 1.16, scaleY: 0.82, y: 4, duration: 0.12, ease: "power2.out" }, 0)
      .to(r.armLeft, { x: 0, y: 0, rotation: 34, duration: 0.12 }, 0)
      .to(r.armRight, { x: 0, y: 0, rotation: -34, duration: 0.12 }, 0)
      .call(() => this.setEyes("happy"), [], 0.12)
      .to(r.root, { scaleX: 0.88, scaleY: 1.14, y: -38, duration: 0.24, ease: "power2.out" }, 0.12)
      .to(r.flipPivot, { rotation: 360, duration: 0.44, ease: "power2.inOut" }, 0.12)
      .to(r.armLeft, { x: -2, y: -8, rotation: 132, duration: 0.18, ease: "back.out(1.6)" }, 0.12)
      .to(r.armRight, { x: 2, y: -8, rotation: -132, duration: 0.18, ease: "back.out(1.6)" }, 0.12)
      .to(r.blushLayer, { opacity: 0.44, duration: 0.16 }, 0.12)
      .fromTo(
        r.fxSparkles,
        { opacity: 0, scale: 0.45 },
        { opacity: 1, scale: 1.14, duration: 0.2, ease: "back.out(2)" },
        0.16,
      )
      .to(r.root, { scaleX: 0.94, scaleY: 1.06, y: 0, duration: 0.22, ease: "power2.in" }, 0.36)
      .to(r.fxSparkles, { opacity: 0, scale: 0.7, duration: 0.16 }, 0.44)
      .to(r.root, { scaleX: 1.18, scaleY: 0.81, y: 0, duration: 0.08, ease: "power3.out" }, 0.58)
      .to(r.root, { scaleX: 0.96, scaleY: 1.05, duration: 0.12, ease: "power2.out" }, 0.66)
      .to(r.root, { scaleX: 1, scaleY: 1, duration: 0.1, ease: "power2.out" }, 0.78)
      .call(() => {
        gsap.set(r.flipPivot, { rotation: 0 });
        this.wave();
      }, [], 0.88);
  }

  /** 有未读通知时的原地加速冲刺姿态：前倾身体、快速交替摆腿摆臂、兴奋笑眼与星光闪烁。 */
  public sprint(direction: -1 | 1): void {
    const r = this.refs;
    const tl = this.replacePose();
    this.clearFx();
    this.setEyes("happy");

    gsap.set(r.flipPivot, { rotation: 0 });
    this.quickFacingRot(direction * 14);
    this.quickFacingX(direction * 4.5);
    this.quickLookX(direction * 8.5);
    this.quickLookY(-1.2);

    tl.to(r.blushLayer, { opacity: 0.45, duration: 0.14 }, 0)
      .to(r.faceRig, { x: direction * 3.5, y: -1.5, duration: 0.12, ease: "power2.out" }, 0)
      .to(r.fxSparkles, { opacity: 0.85, scale: 1.04, duration: 0.16, ease: "power2.out" }, 0);

    const stride = gsap.timeline({ repeat: -1 });
    stride
      // 左脚蹬地、右脚前跨 + 身体弹起挤压
      .to(r.root, { scaleX: 0.94, scaleY: 1.07, y: -7, duration: 0.11, ease: "power2.out" }, 0)
      .to(r.root, { scaleX: 1.08, scaleY: 0.91, y: 0, duration: 0.11, ease: "power2.in" }, 0.11)
      .to(r.root, { scaleX: 0.94, scaleY: 1.07, y: -7, duration: 0.11, ease: "power2.out" }, 0.22)
      .to(r.root, { scaleX: 1.08, scaleY: 0.91, y: 0, duration: 0.11, ease: "power2.in" }, 0.33)
      .to(r.upperBody, { rotation: direction * 11, y: -3.5, duration: 0.11, ease: "sine.inOut" }, 0)
      .to(r.upperBody, { rotation: direction * 6.5, y: 1.5, duration: 0.11, ease: "sine.inOut" }, 0.11)
      .to(r.upperBody, { rotation: direction * 11, y: -3.5, duration: 0.11, ease: "sine.inOut" }, 0.22)
      .to(r.upperBody, { rotation: direction * 6.5, y: 1.5, duration: 0.11, ease: "sine.inOut" }, 0.33)
      .to(r.footLeft, { x: direction * -9, y: -7, rotation: direction * 36, duration: 0.11, ease: "power1.inOut" }, 0)
      .to(r.footLeft, { x: direction * 9, y: 1, rotation: direction * -34, duration: 0.11, ease: "power1.inOut" }, 0.11)
      .to(r.footLeft, { x: direction * -9, y: -7, rotation: direction * 36, duration: 0.11, ease: "power1.inOut" }, 0.22)
      .to(r.footLeft, { x: direction * 9, y: 1, rotation: direction * -34, duration: 0.11, ease: "power1.inOut" }, 0.33)
      .to(r.footRight, { x: direction * 9, y: 1, rotation: direction * -34, duration: 0.11, ease: "power1.inOut" }, 0)
      .to(r.footRight, { x: direction * -9, y: -7, rotation: direction * 36, duration: 0.11, ease: "power1.inOut" }, 0.11)
      .to(r.footRight, { x: direction * 9, y: 1, rotation: direction * -34, duration: 0.11, ease: "power1.inOut" }, 0.22)
      .to(r.footRight, { x: direction * -9, y: -7, rotation: direction * 36, duration: 0.11, ease: "power1.inOut" }, 0.33)
      .to(r.armLeft, { rotation: 66, y: -3, duration: 0.11, ease: "sine.inOut" }, 0)
      .to(r.armLeft, { rotation: -22, y: 2, duration: 0.11, ease: "sine.inOut" }, 0.11)
      .to(r.armLeft, { rotation: 66, y: -3, duration: 0.11, ease: "sine.inOut" }, 0.22)
      .to(r.armLeft, { rotation: -22, y: 2, duration: 0.11, ease: "sine.inOut" }, 0.33)
      .to(r.armRight, { rotation: 22, y: 2, duration: 0.11, ease: "sine.inOut" }, 0)
      .to(r.armRight, { rotation: -66, y: -3, duration: 0.11, ease: "sine.inOut" }, 0.11)
      .to(r.armRight, { rotation: 22, y: 2, duration: 0.11, ease: "sine.inOut" }, 0.22)
      .to(r.armRight, { rotation: -66, y: -3, duration: 0.11, ease: "sine.inOut" }, 0.33)
      .to(r.fxSparkles, { opacity: 0.45, scale: 0.88, rotation: -8, duration: 0.22, ease: "sine.inOut" }, 0)
      .to(r.fxSparkles, { opacity: 0.95, scale: 1.1, rotation: 8, duration: 0.22, ease: "sine.inOut" }, 0.22);

    tl.add(stride, 0.04);
  }

  public dispose(): void {
    this.poseTl?.kill();
    this.poseTl = null;
    this.blinkTl.kill();
    const r = this.refs;
    gsap.killTweensOf([
      r.root,
      r.flipPivot,
      r.facingPivot,
      r.upperBody,
      r.faceRig,
      r.faceLookLayer,
      r.eyeLeftDefault,
      r.eyeRightDefault,
      r.blushLayer,
      r.armLeft,
      r.armRight,
      r.footLeft,
      r.footRight,
      r.fxSparkles,
      r.fxQuestionMark,
      r.fxWaveLines,
    ]);
  }
}
