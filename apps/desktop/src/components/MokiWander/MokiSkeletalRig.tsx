import { forwardRef, useId, useImperativeHandle, useRef } from "react";
import type { MokiRigRefs } from "./types";

/**
 * 240x240 Moki 骨骼分层矢量角色（零水印，与 Rive `MokiMascot` 完全同构）：
 * - 修复了手臂负坐标渐变白缝（改用百分比 objectBoundingBox 渐变）
 * - 移除了写死在躯干上的腋下褐色阴影斑
 * - 脚底基准点严格锚定在 (120, 200)，空翻质心锚定在 (120, 135)
 */
export const MokiSkeletalRig = forwardRef<MokiRigRefs | null, Readonly<{ className?: string }>>(
  function MokiSkeletalRig({ className }, forwardedRef) {
    const rawId = useId();
    const s = `mrig_${rawId.replace(/[^a-zA-Z0-9_-]/g, "")}`;

    const rootRef = useRef<SVGGElement>(null);
    const flipPivotRef = useRef<SVGGElement>(null);
    const facingPivotRef = useRef<SVGGElement>(null);
    const upperBodyRef = useRef<SVGGElement>(null);
    const faceRigRef = useRef<SVGGElement>(null);
    const faceLookLayerRef = useRef<SVGGElement>(null);
    const eyesDefaultRef = useRef<SVGGElement>(null);
    const eyeLeftDefaultRef = useRef<SVGGElement>(null);
    const eyeRightDefaultRef = useRef<SVGGElement>(null);
    const eyesHappyRef = useRef<SVGGElement>(null);
    const eyesSquintRef = useRef<SVGGElement>(null);
    const eyesSleepRef = useRef<SVGGElement>(null);
    const blushLayerRef = useRef<SVGGElement>(null);
    const armLeftRef = useRef<SVGGElement>(null);
    const armRightRef = useRef<SVGGElement>(null);
    const footLeftRef = useRef<SVGGElement>(null);
    const footRightRef = useRef<SVGGElement>(null);
    const fxSparklesRef = useRef<SVGGElement>(null);
    const fxQuestionMarkRef = useRef<SVGGElement>(null);
    const fxWaveLinesRef = useRef<SVGGElement>(null);

    useImperativeHandle<MokiRigRefs | null, MokiRigRefs | null>(forwardedRef, () => {
      if (
        !rootRef.current ||
        !flipPivotRef.current ||
        !facingPivotRef.current ||
        !upperBodyRef.current ||
        !faceRigRef.current ||
        !faceLookLayerRef.current ||
        !eyesDefaultRef.current ||
        !eyeLeftDefaultRef.current ||
        !eyeRightDefaultRef.current ||
        !eyesHappyRef.current ||
        !eyesSquintRef.current ||
        !eyesSleepRef.current ||
        !blushLayerRef.current ||
        !armLeftRef.current ||
        !armRightRef.current ||
        !footLeftRef.current ||
        !footRightRef.current ||
        !fxSparklesRef.current ||
        !fxQuestionMarkRef.current ||
        !fxWaveLinesRef.current
      ) {
        return null;
      }
      return {
        root: rootRef.current,
        flipPivot: flipPivotRef.current,
        facingPivot: facingPivotRef.current,
        upperBody: upperBodyRef.current,
        faceRig: faceRigRef.current,
        faceLookLayer: faceLookLayerRef.current,
        eyesDefault: eyesDefaultRef.current,
        eyeLeftDefault: eyeLeftDefaultRef.current,
        eyeRightDefault: eyeRightDefaultRef.current,
        eyesHappy: eyesHappyRef.current,
        eyesSquint: eyesSquintRef.current,
        eyesSleep: eyesSleepRef.current,
        blushLayer: blushLayerRef.current,
        armLeft: armLeftRef.current,
        armRight: armRightRef.current,
        footLeft: footLeftRef.current,
        footRight: footRightRef.current,
        fxSparkles: fxSparklesRef.current,
        fxQuestionMark: fxQuestionMarkRef.current,
        fxWaveLines: fxWaveLinesRef.current,
      };
    }, []);

    const torsoD =
      "M 120 60 C 158.84 60, 177.38 75.66, 178.63 112.62 C 179.38 135.17, 180.38 152.71, 176.12 167.11 C 171.61 180.27, 154.45 185.28, 120 185.28 C 85.55 185.28, 68.39 180.27, 63.88 167.11 C 59.62 152.71, 60.62 135.17, 61.37 112.62 C 62.62 75.66, 81.16 60, 120 60 Z";

    return (
      <svg
        aria-hidden="true"
        className={className}
        viewBox="0 0 240 240"
        xmlns="http://www.w3.org/2000/svg"
      >
        <defs>
          <clipPath id={`${s}_torso_clip`}>
            <path d={torsoD} />
          </clipPath>

          <radialGradient id={`${s}_cream_main`} gradientUnits="userSpaceOnUse" cx="137" cy="90" r="104">
            <stop offset="0%" stopColor="#FCF4E3" />
            <stop offset="22%" stopColor="#F8E9D0" />
            <stop offset="50%" stopColor="#F0DEC2" />
            <stop offset="76%" stopColor="#E5CEAE" />
            <stop offset="93%" stopColor="#DAC09B" />
            <stop offset="100%" stopColor="#D0B28A" />
          </radialGradient>

          <radialGradient id={`${s}_matte_dome`} gradientUnits="userSpaceOnUse" cx="126" cy="84" r="50">
            <stop offset="0%" stopColor="#FFFDF8" stopOpacity="0.58" />
            <stop offset="55%" stopColor="#FCF2DF" stopOpacity="0.22" />
            <stop offset="100%" stopColor="#FCF2DF" stopOpacity="0" />
          </radialGradient>

          <linearGradient id={`${s}_belly_ao`} gradientUnits="userSpaceOnUse" x1="138" y1="78" x2="82" y2="183">
            <stop offset="0%" stopColor="#FFF8EB" stopOpacity="0" />
            <stop offset="53%" stopColor="#E5CEAE" stopOpacity="0.14" />
            <stop offset="83%" stopColor="#D2B48C" stopOpacity="0.46" />
            <stop offset="100%" stopColor="#BF9C70" stopOpacity="0.72" />
          </linearGradient>

          <radialGradient id={`${s}_right_rim`} gradientUnits="userSpaceOnUse" cx="177" cy="118" r="55">
            <stop offset="0%" stopColor="#FFF9ED" stopOpacity="0.54" />
            <stop offset="50%" stopColor="#FBEED8" stopOpacity="0.16" />
            <stop offset="100%" stopColor="#FBEED8" stopOpacity="0" />
          </radialGradient>

          <linearGradient id={`${s}_edge_rim`} gradientUnits="userSpaceOnUse" x1="166" y1="70" x2="74" y2="180">
            <stop offset="0%" stopColor="#DEC9AC" stopOpacity="0.54" />
            <stop offset="50%" stopColor="#D4BB99" stopOpacity="0.44" />
            <stop offset="100%" stopColor="#BC9B72" stopOpacity="0.72" />
          </linearGradient>

          <radialGradient id={`${s}_mint_3d`} gradientUnits="userSpaceOnUse" cx="147" cy="71" r="56">
            <stop offset="0%" stopColor="#C4E6D1" />
            <stop offset="36%" stopColor="#A1D7BE" />
            <stop offset="72%" stopColor="#86C9B1" />
            <stop offset="100%" stopColor="#6AA891" />
          </radialGradient>

          <linearGradient id={`${s}_seam_glow`} gradientUnits="userSpaceOnUse" x1="121" y1="58" x2="186" y2="109">
            <stop offset="0%" stopColor="#FFFDF8" stopOpacity="0.50" />
            <stop offset="65%" stopColor="#FDF3E1" stopOpacity="0.32" />
            <stop offset="100%" stopColor="#F5E3C9" stopOpacity="0.12" />
          </linearGradient>

          <linearGradient id={`${s}_arm_l_grad`} x1="34%" y1="92%" x2="76%" y2="8%">
            <stop offset="0%" stopColor="#DABF9A" />
            <stop offset="46%" stopColor="#E8D1B1" />
            <stop offset="82%" stopColor="#EED9BC" />
            <stop offset="100%" stopColor="#F1DFC3" />
          </linearGradient>

          <linearGradient id={`${s}_arm_r_grad`} x1="66%" y1="92%" x2="24%" y2="8%">
            <stop offset="0%" stopColor="#E2C8A5" />
            <stop offset="46%" stopColor="#F0E0C4" />
            <stop offset="82%" stopColor="#F5E6CC" />
            <stop offset="100%" stopColor="#F7E9D1" />
          </linearGradient>

          <linearGradient id={`${s}_foot_l_grad`} x1="52%" y1="2%" x2="48%" y2="98%">
            <stop offset="0%" stopColor="#B39066" />
            <stop offset="34%" stopColor="#D5B68E" />
            <stop offset="68%" stopColor="#E8D0AF" />
            <stop offset="90%" stopColor="#D8B991" />
            <stop offset="100%" stopColor="#BD9C73" />
          </linearGradient>

          <linearGradient id={`${s}_foot_r_grad`} x1="52%" y1="2%" x2="48%" y2="98%">
            <stop offset="0%" stopColor="#B69368" />
            <stop offset="32%" stopColor="#DCBE97" />
            <stop offset="66%" stopColor="#EFE0C4" />
            <stop offset="88%" stopColor="#DFC39D" />
            <stop offset="100%" stopColor="#C3A278" />
          </linearGradient>

          <linearGradient id={`${s}_eye_fill`} x1="35%" y1="0%" x2="65%" y2="100%">
            <stop offset="0%" stopColor="#284447" />
            <stop offset="32%" stopColor="#1A3437" />
            <stop offset="75%" stopColor="#132A2C" />
            <stop offset="100%" stopColor="#0E2022" />
          </linearGradient>

          <radialGradient id={`${s}_eye_sheen`} cx="52%" cy="25%" r="46%">
            <stop offset="0%" stopColor="#557578" stopOpacity="0.42" />
            <stop offset="58%" stopColor="#395659" stopOpacity="0.15" />
            <stop offset="100%" stopColor="#1A3437" stopOpacity="0" />
          </radialGradient>

          <linearGradient id={`${s}_eye_socket`} x1="25%" y1="0%" x2="75%" y2="100%">
            <stop offset="0%" stopColor="#C6AC89" />
            <stop offset="50%" stopColor="#E4CFB1" />
            <stop offset="100%" stopColor="#FDF3E1" />
          </linearGradient>

          <radialGradient id={`${s}_blush_grad`} cx="50%" cy="50%" r="50%">
            <stop offset="0%" stopColor="#F28D7D" stopOpacity="1" />
            <stop offset="54%" stopColor="#F49D8E" stopOpacity="0.50" />
            <stop offset="100%" stopColor="#F49D8E" stopOpacity="0" />
          </radialGradient>

          <linearGradient id={`${s}_fx_cream`} x1="25%" y1="10%" x2="75%" y2="95%">
            <stop offset="0%" stopColor="#F7E7CE" />
            <stop offset="56%" stopColor="#E7CEAA" />
            <stop offset="100%" stopColor="#CCA87D" />
          </linearGradient>

          <linearGradient id={`${s}_fx_mint`} x1="20%" y1="10%" x2="80%" y2="90%">
            <stop offset="0%" stopColor="#C8E8D4" />
            <stop offset="55%" stopColor="#86C9B1" />
            <stop offset="100%" stopColor="#69A790" />
          </linearGradient>
        </defs>

        <g ref={rootRef}>
          <g ref={flipPivotRef}>
            <g ref={facingPivotRef}>
              <g ref={footLeftRef}>
                <path
                  d="M 82.42 166.48 C 80.54 180.89, 81.79 194.04, 90.56 198.05 C 99.33 201.81, 111.86 199.05, 114.74 191.54 C 116.49 185.9, 115.62 175.25, 114.36 166.48 Z"
                  fill={`url(#${s}_foot_l_grad)`}
                  stroke="#C3A279"
                  strokeWidth="0.6"
                />
              </g>

              <g ref={footRightRef}>
                <path
                  d="M 125.64 166.48 C 124.38 175.25, 123.51 185.9, 125.26 191.54 C 128.14 199.05, 140.67 201.81, 149.44 198.05 C 158.21 194.04, 159.46 180.89, 157.58 166.48 Z"
                  fill={`url(#${s}_foot_r_grad)`}
                  stroke="#C7A57B"
                  strokeWidth="0.6"
                />
              </g>

              <g ref={upperBodyRef}>
                <g>
                  <path d={torsoD} fill={`url(#${s}_cream_main)`} />
                  <path d={torsoD} fill={`url(#${s}_matte_dome)`} />
                  <path d={torsoD} fill={`url(#${s}_belly_ao)`} />
                  <path d={torsoD} fill={`url(#${s}_right_rim)`} />
                  <g clipPath={`url(#${s}_torso_clip)`}>
                    <path
                      d="M 120.88 58.5 C 143.43 74.15, 165.35 91.69, 186.65 109.23"
                      fill="none"
                      stroke={`url(#${s}_seam_glow)`}
                      strokeLinecap="round"
                      strokeWidth="3.8"
                    />
                    <path
                      d="M 121.88 57.5 H 187.65 V 108.23 C 166.35 90.69, 144.43 73.15, 121.88 57.5 Z"
                      fill={`url(#${s}_mint_3d)`}
                    />
                    <path
                      d="M 121.88 57.5 C 144.43 73.15, 166.35 90.69, 187.65 108.23"
                      fill="none"
                      stroke="#78B49C"
                      strokeOpacity="0.38"
                      strokeWidth="0.7"
                    />
                  </g>
                  <path
                    d={torsoD}
                    fill="none"
                    stroke={`url(#${s}_edge_rim)`}
                    strokeWidth="0.75"
                  />
                </g>

                <g ref={armLeftRef}>
                  <g transform="translate(69.5, 132)">
                    <path
                      d="M -8.5 -3.5 C -14.8 5.5, -18.2 20.5, -15.0 30.2 C -12.0 38.6, -1.2 39.5, 5.4 32.5 C 10.2 27.2, 10.8 12.5, 8.2 -2.2 C 5.8 -9.2, -4.2 -9.8, -8.5 -3.5 Z"
                      fill={`url(#${s}_arm_l_grad)`}
                    />
                    <path
                      d="M -13.5 9.5 C -16.8 17.5, -17.2 25.0, -15.0 30.2 C -12.0 38.6, -1.2 39.5, 5.4 32.5 C 7.5 30.2, 8.8 26.2, 9.5 21.0"
                      fill="none"
                      stroke="#C9A67D"
                      strokeLinecap="round"
                      strokeWidth="0.65"
                    />
                  </g>
                </g>

                <g ref={armRightRef}>
                  <g transform="translate(170.5, 132)">
                    <path
                      d="M 8.5 -3.5 C 14.8 5.5, 18.2 20.5, 15.0 30.2 C 12.0 38.6, 1.2 39.5, -5.4 32.5 C -10.2 27.2, -10.8 12.5, -8.2 -2.2 C -5.8 -9.2, 4.2 -9.8, 8.5 -3.5 Z"
                      fill={`url(#${s}_arm_r_grad)`}
                    />
                    <path
                      d="M 13.5 9.5 C 16.8 17.5, 17.2 25.0, 15.0 30.2 C 12.0 38.6, 1.2 39.5, -5.4 32.5 C -7.5 30.2, -8.8 26.2, -9.5 21.0"
                      fill="none"
                      stroke="#D1B28A"
                      strokeLinecap="round"
                      strokeWidth="0.65"
                    />
                  </g>
                </g>

                <g ref={faceRigRef}>
                  <g ref={faceLookLayerRef}>
                    <g opacity="0" ref={blushLayerRef}>
                      <ellipse cx="87.5" cy="128" fill={`url(#${s}_blush_grad)`} rx="14.5" ry="8.8" />
                      <ellipse cx="154.5" cy="128" fill={`url(#${s}_blush_grad)`} rx="14.5" ry="8.8" />
                    </g>

                    <g opacity="1" ref={eyesDefaultRef}>
                      <g ref={eyeLeftDefaultRef}>
                        <g transform="translate(103.09, 114.5)">
                          <rect fill={`url(#${s}_eye_socket)`} height="23.56" rx="6.64" width="13.28" x="-6.64" y="-11.78" />
                          <rect fill={`url(#${s}_eye_fill)`} height="20.54" rx="5.26" width="10.52" x="-5.26" y="-10.27" />
                          <rect fill={`url(#${s}_eye_sheen)`} height="20.54" rx="5.26" width="10.52" x="-5.26" y="-10.27" />
                        </g>
                      </g>
                      <g ref={eyeRightDefaultRef}>
                        <g transform="translate(139.42, 114.5)">
                          <rect fill={`url(#${s}_eye_socket)`} height="23.56" rx="6.51" width="13.02" x="-6.51" y="-11.78" />
                          <rect fill={`url(#${s}_eye_fill)`} height="20.54" rx="5.14" width="10.28" x="-5.14" y="-10.27" />
                          <rect fill={`url(#${s}_eye_sheen)`} height="20.54" rx="5.14" width="10.28" x="-5.14" y="-10.27" />
                        </g>
                      </g>
                    </g>

                    <g opacity="0" ref={eyesHappyRef}>
                      <g transform="translate(103.09, 114.5)">
                        <path
                          d="M -9.8 4.2 C -9.8 -7.8, 9.8 -7.8, 9.8 4.2 C 9.8 8.2, 5.2 9.2, 2.8 5.8 C 1.2 3.4, -1.2 3.4, -2.8 5.8 C -5.2 9.2, -9.8 8.2, -9.8 4.2 Z"
                          fill={`url(#${s}_eye_socket)`}
                        />
                        <path
                          d="M -8.2 3.5 C -8.2 -6.0, 8.2 -6.0, 8.2 3.5 C 8.2 6.6, 4.4 7.4, 2.4 4.5 C 0.9 2.2, -0.9 2.2, -2.4 4.5 C -4.4 7.4, -8.2 6.6, -8.2 3.5 Z"
                          fill={`url(#${s}_eye_fill)`}
                        />
                      </g>
                      <g transform="translate(139.42, 114.5)">
                        <path
                          d="M -9.8 4.2 C -9.8 -7.8, 9.8 -7.8, 9.8 4.2 C 9.8 8.2, 5.2 9.2, 2.8 5.8 C 1.2 3.4, -1.2 3.4, -2.8 5.8 C -5.2 9.2, -9.8 8.2, -9.8 4.2 Z"
                          fill={`url(#${s}_eye_socket)`}
                        />
                        <path
                          d="M -8.2 3.5 C -8.2 -6.0, 8.2 -6.0, 8.2 3.5 C 8.2 6.6, 4.4 7.4, 2.4 4.5 C 0.9 2.2, -0.9 2.2, -2.4 4.5 C -4.4 7.4, -8.2 6.6, -8.2 3.5 Z"
                          fill={`url(#${s}_eye_fill)`}
                        />
                      </g>
                    </g>

                    <g opacity="0" ref={eyesSquintRef}>
                      <g transform="translate(103.09, 116.5) rotate(6)">
                        <rect fill={`url(#${s}_eye_socket)`} height="12" rx="6" width="16" x="-8" y="-6" />
                        <rect fill={`url(#${s}_eye_fill)`} height="9.2" rx="4.6" width="13.2" x="-6.6" y="-4.6" />
                      </g>
                      <g transform="translate(139.42, 116.5) rotate(-6)">
                        <rect fill={`url(#${s}_eye_socket)`} height="12" rx="6" width="15.8" x="-7.9" y="-6" />
                        <rect fill={`url(#${s}_eye_fill)`} height="9.2" rx="4.6" width="13" x="-6.5" y="-4.6" />
                      </g>
                    </g>

                    <g opacity="0" ref={eyesSleepRef}>
                      <g transform="translate(103.09, 116)">
                        <path d="M -5.8 -0.4 C -2.2 2.0, 2.2 2.0, 5.8 -0.4" fill="none" opacity="0.72" stroke="#FBF0DC" strokeLinecap="round" strokeWidth="3" />
                        <path d="M -5.6 -1.2 C -2.2 1.2, 2.2 1.2, 5.6 -1.2" fill="none" stroke="#183235" strokeLinecap="round" strokeWidth="3.2" />
                      </g>
                      <g transform="translate(139.42, 116)">
                        <path d="M -5.7 -0.4 C -2.2 2.0, 2.2 2.0, 5.7 -0.4" fill="none" opacity="0.72" stroke="#FBF0DC" strokeLinecap="round" strokeWidth="3" />
                        <path d="M -5.5 -1.2 C -2.2 1.2, 2.2 1.2, 5.5 -1.2" fill="none" stroke="#183235" strokeLinecap="round" strokeWidth="3.2" />
                      </g>
                    </g>
                  </g>
                </g>
              </g>

              <g>
                <g opacity="0" ref={fxWaveLinesRef}>
                  <rect
                    fill={`url(#${s}_fx_cream)`}
                    height="17"
                    rx="3.6"
                    stroke="#D0B189"
                    strokeWidth="0.5"
                    transform="rotate(-22 39.6 54.5)"
                    width="7.2"
                    x="36"
                    y="46"
                  />
                  <rect
                    fill={`url(#${s}_fx_cream)`}
                    height="15.2"
                    rx="3.4"
                    stroke="#D0B189"
                    strokeWidth="0.5"
                    transform="rotate(-48 26.9 68.6)"
                    width="6.8"
                    x="23.5"
                    y="61"
                  />
                </g>

                <g opacity="0" ref={fxQuestionMarkRef}>
                  <path
                    d="M 190 48 C 190 42, 198.5 42, 198.5 48 C 198.5 52, 194.2 53.5, 194.2 57.5"
                    fill="none"
                    stroke={`url(#${s}_fx_cream)`}
                    strokeLinecap="round"
                    strokeWidth="5.6"
                  />
                  <circle cx="194.2" cy="66" fill={`url(#${s}_fx_cream)`} r="3.1" />
                </g>

                <g opacity="0" ref={fxSparklesRef}>
                  <path
                    d="M 40 34 C 41.5 39.5, 43.5 41.5, 49 43 C 43.5 44.5, 41.5 46.5, 40 52 C 38.5 46.5, 36.5 44.5, 31 43 C 36.5 41.5, 38.5 39.5, 40 34 Z"
                    fill={`url(#${s}_fx_mint)`}
                  />
                  <path
                    d="M 196 42 C 197 45.8, 198.2 47, 202 48 C 198.2 49, 197 50.2, 196 54 C 195 50.2, 193.8 49, 190 48 C 193.8 47, 195 45.8, 196 42 Z"
                    fill={`url(#${s}_fx_cream)`}
                  />
                </g>
              </g>
            </g>
          </g>
        </g>
      </svg>
    );
  },
);
