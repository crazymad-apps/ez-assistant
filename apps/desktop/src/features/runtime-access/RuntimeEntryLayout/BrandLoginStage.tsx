import type { AppBrand } from "../../../brand";
import { Icon, type IconName } from "../../../components/Icon";
import styles from "./index.module.scss";

const CUSTOM_CAPABILITY_PILLARS: readonly Readonly<{
  id: "local" | "sync" | "plugins";
  icon: IconName;
  title: string;
  summary: string;
}>[] = [
  {
    id: "local",
    icon: "shield",
    title: "本地隐私执行",
    summary: "数据与沙箱留在手边",
  },
  {
    id: "sync",
    icon: "globe",
    title: "跨端默契协同",
    summary: "桌面与 Web 无缝接力",
  },
  {
    id: "plugins",
    icon: "plugin",
    title: "插件能力生态",
    summary: "随手挂载工具与技能",
  },
];

export type BrandLoginStageProps = Readonly<{
  brand: AppBrand;
  heroTitle: string;
  heroSubtitle: string;
}>;

/** 非 Moki 定制品牌的登录页左侧舞台：以配置的 Logo 或主视觉图替代 Moki 骨骼角色。 */
export function BrandLoginStage(props: BrandLoginStageProps) {
  const { brand, heroTitle, heroSubtitle } = props;

  return (
    <aside
      aria-label={`${brand.title} 品牌介绍`}
      className={styles.brand_stage}
      data-custom-brand-stage="true"
    >
      <div aria-hidden="true" className={styles.stage_spotlight} />
      <div aria-hidden="true" className={styles.orb_primary} />
      <div aria-hidden="true" className={styles.orb_secondary} />

      <div className={styles.brand_hero} data-entry-hero>
        <div className={styles.custom_brand_showcase}>
          {brand.hero_image_url ? (
            <img
              alt={brand.title}
              className={styles.custom_hero_image}
              data-brand-hero="image"
              draggable={false}
              src={brand.hero_image_url}
            />
          ) : (
            <div className={styles.custom_logo_badge} data-brand-hero="logo">
              <img
                alt={brand.title}
                className={styles.custom_logo_image}
                draggable={false}
                height={56}
                src={brand.logo_url}
                width={56}
              />
            </div>
          )}
        </div>

        <div className={styles.hero_copy}>
          <h1 className={styles.hero_title}>{heroTitle}</h1>
          <p className={styles.hero_subtitle}>{heroSubtitle}</p>
        </div>

        <div aria-label="核心特性" className={styles.pillar_grid} role="list">
          {CUSTOM_CAPABILITY_PILLARS.map((pillar) => (
            <div className={styles.pillar_card_static} key={pillar.id} role="listitem">
              <span aria-hidden="true" className={styles.pillar_icon}>
                <Icon name={pillar.icon} size={15} />
              </span>
              <span className={styles.pillar_text}>
                <strong>{pillar.title}</strong>
                <small>{pillar.summary}</small>
              </span>
            </div>
          ))}
        </div>
      </div>
    </aside>
  );
}
