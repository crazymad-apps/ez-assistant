import { useId, useMemo, type CSSProperties } from "react";
import { getAppBrand } from "../../brand";
import {
  MokiCharacter,
  MokiWordmark,
  type MokiCharacterVariant,
} from "../MokiBrand";
import styles from "./index.module.scss";

export type BrandWordmarkProps = Readonly<{
  variant?: "standing" | "wave";
  empty?: boolean;
  height?: number;
  className?: string;
}>;

/** 为内联 SVG 内的定义 ID 增加实例前缀，避免页面多处字标共享梯度或遮罩 ID。 */
function scopeInlineSvgIds(raw: string, scope: string): string {
  const ids = new Set<string>();
  for (const match of raw.matchAll(/\bid="([^"]+)"/g)) {
    if (match[1]) ids.add(match[1]);
  }
  let scoped = raw;
  for (const id of ids) {
    const next = `${scope}-${id}`;
    scoped = scoped
      .replaceAll(`id="${id}"`, `id="${next}"`)
      .replaceAll(`url(#${id})`, `url(#${next})`)
      .replaceAll(`href="#${id}"`, `href="#${next}"`);
  }
  return scoped;
}

/**
 * 统一品牌字标：
 * - 默认 Moki 品牌沿用原有动态 MokiWordmark；
 * - 自定义 SVG 字标以内联渲染以继承主题 currentColor（自动适配浅/深色），PNG 字标走 img；
 * - 未配置字标时回退为「Logo 图标 + 标题」组合。
 */
export function BrandWordmark(props: BrandWordmarkProps) {
  const { variant = "wave", empty = false, height = 26, className } = props;
  const brand = getAppBrand();
  const raw_id = useId();
  const scope = `bw_${raw_id.replace(/[^a-zA-Z0-9_-]/g, "")}`;
  const inline_svg = useMemo(
    () => (brand.wordmark_svg ? scopeInlineSvgIds(brand.wordmark_svg, scope) : null),
    [brand.wordmark_svg, scope],
  );

  if (brand.is_moki) {
    return (
      <MokiWordmark
        className={className}
        empty={empty}
        height={height}
        variant={variant}
      />
    );
  }

  if (inline_svg) {
    return (
      <span
        className={className ? `${styles.wordmark_custom} ${className}` : styles.wordmark_custom}
        data-brand-wordmark="svg"
        style={{ "--brand-wordmark-height": `${height}px` } as CSSProperties}
        dangerouslySetInnerHTML={{ __html: inline_svg }}
      />
    );
  }

  if (brand.wordmark_url) {
    return (
      <span
        className={className ? `${styles.wordmark_custom} ${className}` : styles.wordmark_custom}
        data-brand-wordmark="image"
        style={{ "--brand-wordmark-height": `${height}px` } as CSSProperties}
      >
        <img
          alt={brand.title}
          className={styles.wordmark_image}
          draggable={false}
          src={brand.wordmark_url}
        />
      </span>
    );
  }

  const icon_size = Math.max(20, Math.min(height, 36));
  return (
    <span
      className={className ? `${styles.lockup} ${className}` : styles.lockup}
      data-brand-wordmark="lockup"
      style={{ "--brand-lockup-icon-size": `${icon_size}px` } as CSSProperties}
    >
      <img
        alt=""
        aria-hidden="true"
        className={styles.lockup_icon}
        draggable={false}
        height={icon_size}
        src={brand.logo_url}
        width={icon_size}
      />
      <span className={styles.lockup_title}>{brand.title}</span>
    </span>
  );
}

export type BrandEmblemProps = Readonly<{
  variant?: MokiCharacterVariant;
  size?: number;
  alt?: string;
  className?: string;
}>;

/**
 * 统一品牌视觉徽章（新会话空态与占位面板）：
 * - 默认 Moki 品牌渲染对应姿态的 MokiCharacter；
 * - 自定义品牌渲染配置的 Logo，不露出 Moki 角色。
 */
export function BrandEmblem(props: BrandEmblemProps) {
  const { variant = "idle", size = 64, alt, className } = props;
  const brand = getAppBrand();

  if (brand.is_moki) {
    return (
      <MokiCharacter
        alt={alt ?? brand.title}
        className={className}
        size={size}
        variant={variant}
      />
    );
  }

  const resolved_alt = alt ?? "";
  return (
    <img
      alt={resolved_alt}
      aria-hidden={resolved_alt === "" ? "true" : undefined}
      className={className ? `${styles.emblem} ${className}` : styles.emblem}
      data-brand-emblem="custom"
      draggable={false}
      height={size}
      src={brand.logo_url}
      width={size}
    />
  );
}
