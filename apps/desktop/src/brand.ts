import {
  brandHeroImageUrl,
  brandLogoUrl,
  brandWordmarkSvg,
  brandWordmarkUrl,
} from "virtual:brand-assets";

export type AppBrand = Readonly<{
  mode: "moki" | "custom";
  is_moki: boolean;
  title: string;
  display_name: string;
  about_display_name: string;
  copyright: string;
  logo_url: string;
  wordmark_url: string | null;
  wordmark_svg: string | null;
  hero_image_url: string | null;
  fingerprint: string;
}>;

const BUILD_BRAND: AppBrand = Object.freeze({
  mode: __BRAND_CONFIG__.mode,
  is_moki: __BRAND_CONFIG__.mode === "moki",
  title: __BRAND_CONFIG__.title,
  display_name: __BRAND_CONFIG__.displayName,
  about_display_name: __BRAND_CONFIG__.aboutDisplayName,
  copyright: __BRAND_CONFIG__.copyright,
  logo_url: brandLogoUrl,
  wordmark_url: brandWordmarkUrl,
  wordmark_svg: brandWordmarkSvg,
  hero_image_url: brandHeroImageUrl,
  fingerprint: __BRAND_CONFIG__.fingerprint,
});

let active_brand: AppBrand = BUILD_BRAND;

/** 返回当前构建注入的品牌配置；运行时只读，不提供用户态切换。 */
export function getAppBrand(): AppBrand {
  return active_brand;
}

/** 仅供单元测试覆盖品牌模式，生产代码禁止调用。 */
export function setAppBrandForTest(override: Partial<AppBrand> | null): void {
  if (override === null) {
    active_brand = BUILD_BRAND;
    return;
  }
  const mode = override.mode ?? BUILD_BRAND.mode;
  const title = override.title ?? BUILD_BRAND.title;
  const display_name = override.display_name ?? title;
  active_brand = Object.freeze({
    ...BUILD_BRAND,
    ...override,
    mode,
    is_moki: mode === "moki",
    title,
    display_name,
    about_display_name: override.about_display_name ?? display_name,
    copyright: override.copyright ?? `Copyright © 2026 ${title}. 保留所有权利。`,
  });
}
