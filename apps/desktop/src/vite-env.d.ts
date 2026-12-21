/// <reference types="vite/client" />

type BuildBrandConfig = Readonly<{
  mode: "moki" | "custom";
  title: string;
  displayName: string;
  aboutDisplayName: string;
  copyright: string;
  hasWordmark: boolean;
  hasHeroImage: boolean;
  fingerprint: string;
}>;

declare const __APP_VERSION__: string;
declare const __BRAND_CONFIG__: BuildBrandConfig;
declare const __QUICK_ACTIONS_CONFIG__: unknown;

declare module "virtual:brand-assets" {
  export const brandLogoUrl: string;
  export const brandWordmarkUrl: string | null;
  export const brandWordmarkSvg: string | null;
  export const brandHeroImageUrl: string | null;
}
