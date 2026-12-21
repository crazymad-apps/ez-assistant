# Desktop 品牌配置目录

本目录按二级子目录管理构建期品牌配置与素材；每个品牌独占一个子目录，包含一份 `brand.json` 和该品牌所需的图片素材。

## 目录结构

```text
apps/desktop/brands/            # 公开品牌目录（随仓库管理）
├── moki/                       # 默认品牌（Moki · 莫器，保留完整 Moki 视觉与互动）
│   └── brand.json
└── ez-assistant/               # EZ Assistant 品牌（自定义品牌完整示例）
    ├── brand.json
    ├── logo.svg
    ├── icon.macos.svg
    ├── icon.windows.svg
    ├── tray.macos.svg
    ├── wordmark.svg
    └── hero.svg

.local/brands/                  # 私有交付品牌目录（已被根 .gitignore 忽略，不提交 Git）
└── <brand-name>/
    ├── brand.json
    ├── logo.svg                # 支持 .svg / .png
    └── ...                     # 可选平台图标、wordmark、heroImage
```

> 真实客户或私有交付的名称与素材请放在仓库根 `.local/brands/<brand-name>/` 或仓库外目录，不要写入公开目录。

## 使用方式

未指定品牌时默认使用 `moki`。可通过环境变量 `EZ_ASSISTANT_BRAND` 或脚本参数 `--brand` 切换：

```bash
cd apps/desktop

# 按二级目录名称切换（优先查找 .local/brands/<name>/brand.json，其次 apps/desktop/brands/<name>/brand.json）
EZ_ASSISTANT_BRAND=ez-assistant npm run build
EZ_ASSISTANT_BRAND=ez-assistant npm run tauri -- build --bundles app
npm run tauri -- build --brand ez-assistant --bundles app
npm run release:macos -- --brand acme
npm run release:windows -- --brand acme --arch x64
npm run package:linux -- --brand acme

# 开发预览也可直接指定品牌
npm run tauri -- dev --brand ez-assistant

# 或传入仓库外任意品牌目录 / brand.json 路径
npm run tauri -- build --brand /path/to/my-brand --bundles app
```

## `brand.json` 字段说明

仅 `title` 和 `logo` 必填，其余均为可选；所有相对路径相对当前 `brand.json` 所在目录解析。

| 字段 | 必填 | 说明 |
| --- | --- | --- |
| `title` | 是 | 应用名称、窗口标题、HTML `<title>`、托盘提示、系统通知与主要文案；不可包含路径分隔符或非法文件名字符 |
| `logo` | 是 | 主 Logo（`.svg` / `.png`）；用于应用内图标并作为未单独配置的平台图标回退源 |
| `displayName` | 否 | 登录页脚与品牌展示全称；默认等于 `title` |
| `aboutDisplayName` | 否 | 「设置 → 关于」主标题；默认等于 `displayName` |
| `artifactName` | 否 | 安装包交付文件名前缀（仅 ASCII 字母、数字、`.`、`_`、`-`）；未填时若 `title`（空格转 `-`）为合法 ASCII 则沿用，否则回退 `ez-assistant` |
| `macosIcon` | 否 | macOS `.icns` 图标源文件（`.svg` / `.png`）；默认回退 `logo` |
| `windowsIcon` | 否 | Windows `.ico` / PNG 图标源文件（`.svg` / `.png`）；默认回退 `logo` |
| `macosTrayIcon` | 否 | macOS 菜单栏图标源文件（`.svg` / `.png`）；默认回退 `logo` |
| `macosTrayTemplate` | 否 | macOS 托盘是否按单色模板图标渲染；显式提供 `macosTrayIcon` 或使用默认 `moki` 时默认为 `true`，回退彩色 `logo` 时默认为 `false` |
| `wordmark` | 否 | 横版品牌字标图（`.svg` / `.png`）；省略时侧栏、登录页顶部与关于页自动渲染「Logo + 标题」组合 |
| `heroImage` | 否 | 登录页左侧舞台主视觉图（`.svg` / `.png` / `.jpg` / `.jpeg` / `.webp`）；省略时展示配置 Logo 的品牌徽章 |
| `copyright` | 否 | 关于页版权说明；默认 `Copyright © 2026 <title>. 保留所有权利。` |
| `preset` | 否 | 设为 `"moki"` 时启用内置 Moki 专属骨骼动画与巡游彩蛋；其他品牌均按自定义品牌完整替换 |
