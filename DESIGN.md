---
name: Luma Music
description: 深色声场里的玻璃浮岛，托起曲库、同步歌词与听歌统计
colors:
  starlight: "#F5F7FB"
  mist: "#A6AEBF"
  slate: "#848FA2"
  sky-accent: "#8FBAFF"
  heart-rose: "#FF647D"
  ink: "#15171C"
  panel: "#1D2027"
  window: "#242831"
  control: "#2B2F38"
  control-hover: "#373D4B"
  control-active: "#3D495E"
  dock-fallback: "#21242C"
  glass-tint: "#12161F"
  queue-surface: "#1B1F29"
  artwork-fallback: "#363E50"
  service-mint: "#4CD999"
  close-red: "#D53C4C"
  brand-blue: "#9CB3FF"
  brand-violet: "#B3A9FE"
  brand-pink: "#E5A5D3"
  brand-warm: "#FFB49D"
  on-bright: "#171A20"
  on-accent: "#0D203B"
  option-selected: "#2C4054"
  notice: "#313743"
  warning: "#FFB496"
  glass-highlight: "#BDDEFF"
  white: "#FFFFFF"
typography:
  page-title:
    fontFamily: "MiSans, Microsoft YaHei, sans-serif"
    fontSize: "28px"
    fontWeight: 700
  immersive-title:
    fontFamily: "MiSans, Microsoft YaHei, sans-serif"
    fontSize: "23.5px"
    fontWeight: 700
  queue-title:
    fontFamily: "MiSans, Microsoft YaHei, sans-serif"
    fontSize: "20px"
    fontWeight: 700
  section-title:
    fontFamily: "MiSans, Microsoft YaHei, sans-serif"
    fontSize: "15px"
    fontWeight: 500
  body:
    fontFamily: "MiSans, Microsoft YaHei, sans-serif"
    fontSize: "15px"
    fontWeight: 400
  ui:
    fontFamily: "MiSans, Microsoft YaHei, sans-serif"
    fontSize: "14px"
    fontWeight: 400
  caption:
    fontFamily: "MiSans, Microsoft YaHei, sans-serif"
    fontSize: "13px"
    fontWeight: 400
  label:
    fontFamily: "MiSans, Microsoft YaHei, sans-serif"
    fontSize: "12px"
    fontWeight: 500
  clock:
    fontFamily: "MiSans, Microsoft YaHei, sans-serif"
    fontSize: "12.5px"
    fontWeight: 500
rounded:
  micro: "2px"
  keycap: "6px"
  widget: "10px"
  nav: "11px"
  row: "12px"
  panel: "18px"
  dock: "29px"
  pill: "999px"
spacing:
  atom: "2px"
  xs: "4px"
  sm: "8px"
  md: "12px"
  lg: "16px"
  xl: "24px"
  2xl: "32px"
  3xl: "48px"
glass:
  blur: "18px"
  edge-width: "20px"
  edge-power: "3.2"
  refract: "17.0px"
  dispersion: "2.0px"
  saturation: "1.42"
  brightness: "0.025"
  tint: "{colors.glass-tint}"
  tint-strength: "0.43"
  wide-mix: "0.24"
  edge-clarity: "0.30"
  fallback-fill: "rgba(24, 28, 38, 0.91)"
  fallback-stroke: "rgba(255, 255, 255, 0.086)"
  shadow: "0 18px 88px rgba(0, 0, 0, 0.46)"
  shadow-dispersion: "1.75"
  capture-scale: "0.50"
  capture-pad: "28px"
  scroll-hold: "0.14s"
  return-hold: "0.45s"
  field: "144px"
  margin: "48px"
  panel:
    blur: "16px"
    edge-width: "15px"
    edge-power: "3.4"
    refract: "11px"
    dispersion: "0.95px"
    tint-strength: "0.68"
    clear-tint-strength: "0.56"
    saturation: "1.24"
    clear-saturation: "1.32"
  queue:
    blur: "20px"
    capture-scale: "0.48"
    capture-pad: "30px"
    tint-strength: "0.62"
background:
  scrim: "rgba(21, 23, 28, 0.84)"
  sidebar-top-opacity: "0.72"
  sidebar-bottom-opacity: "0.68"
  max-side: "2048px"
components:
  button-primary:
    backgroundColor: "{colors.starlight}"
    textColor: "{colors.on-bright}"
    typography: "{typography.ui}"
    rounded: "{rounded.pill}"
    height: "36px"
  button-primary-hover:
    backgroundColor: "{colors.white}"
    textColor: "{colors.on-bright}"
    typography: "{typography.ui}"
    rounded: "{rounded.pill}"
    height: "36px"
  button-secondary:
    backgroundColor: "rgba(255, 255, 255, 0.09)"
    textColor: "{colors.starlight}"
    typography: "{typography.ui}"
    rounded: "{rounded.pill}"
    height: "36px"
  button-secondary-hover:
    backgroundColor: "rgba(255, 255, 255, 0.17)"
    textColor: "{colors.starlight}"
    typography: "{typography.ui}"
    rounded: "{rounded.pill}"
    height: "36px"
  icon-button:
    textColor: "{colors.mist}"
    rounded: "{rounded.pill}"
    size: "28px"
  nav-item:
    textColor: "{colors.starlight}"
    typography: "{typography.section-title}"
    rounded: "{rounded.nav}"
    height: "38px"
  nav-item-active:
    backgroundColor: "rgba(143, 186, 255, 0.14)"
    textColor: "{colors.sky-accent}"
    typography: "{typography.section-title}"
    rounded: "{rounded.nav}"
    height: "38px"
  search-field:
    backgroundColor: "rgba(255, 255, 255, 0.05)"
    textColor: "{colors.starlight}"
    typography: "{typography.ui}"
    rounded: "{rounded.panel}"
    height: "36px"
  queue-panel:
    backgroundColor: "rgba(21, 25, 35, 0.88)"
    textColor: "{colors.starlight}"
    typography: "{typography.body}"
    rounded: "{rounded.panel}"
    padding: "15px"
  dock:
    backgroundColor: "rgba(24, 28, 38, 0.91)"
    textColor: "{colors.starlight}"
    typography: "{typography.body}"
    rounded: "{rounded.dock}"
    height: "82px"
  window-button:
    textColor: "{colors.mist}"
    rounded: "{rounded.keycap}"
    width: "36px"
    height: "30px"
  window-button-close-hover:
    backgroundColor: "{colors.close-red}"
    textColor: "{colors.white}"
    rounded: "{rounded.keycap}"
    width: "36px"
    height: "30px"
---

# Design System: Luma Music

## Overview

**Creative North Star: "夜海灯岛"**

Luma Music 是给电脑上听歌的人做的原生桌面播放器：启动后直接落在曲库里，点开封面进入沉浸播放，底部一块悬浮玻璃岛承载播放控制。产品把"听"的连续性放在第一位——同步歌词和听歌统计与曲库同等重要，不是附属小组件；任何新界面都要先保证这两类内容读得清、找得到、跟得上。

视觉气质是"深夜听音室 + 一块被打亮的玻璃"：大面积是安静的墨黑与深灰，专辑封面和环境色是唯一被允许的热闹。层级主要靠亮度、表面和 1px 内沿高光建立，而不是阴影堆叠。玻璃只出现在真正的悬浮/浮层位置（底部 dock、队列、导航选中、搜索框、设置分组），而且要读起来像一种材料：透出并模糊真实背景，上亮下暗的细边，近身阴影。拿不到背景就退回同尺寸的实心表面，绝不让玻璃在别处变成一块灰色塑料板。

交互要短、准、可预期：状态反馈约 120–140ms，面板出现和消失控制在 150–250ms，过渡用不带弹跳的非线性缓动（封面进入沉浸用两端缓的标准曲线 `cubic-bezier(0.4, 0, 0.2, 1)`，0.34s 进入 / 0.26s 退出），不做弹跳和整页入场秀。减少动态时去掉位移和缩放，只保留短淡变和结果。键盘每一步都看得见焦点；最小窗口、150% 缩放和最长的语言下都不能丢操作。

**Key Characteristics:**
- 深色单主题：墨黑底、三级文字、唯一星蓝强调，心红只给收藏。
- 内容优先：封面、同步歌词、听歌统计占视觉重头，界面外壳退后。
- 玻璃是有规则的材料：真实采样、模糊、双边高光、描边、近身阴影，有实色退路，内部不垫不透明灰块。
- 扁平中带光：层级靠基色与表面亮度区分，不靠大阴影；阴影只服务封面和玻璃边缘。
- 紧凑的桌面密度：顶部 78px、侧栏 174–228px、dock 82px、设置行 58–68px。
- 动效克制、可中断、可关闭；一种强调色只有一种用法，一种材质只有一种行为。

界面值以 `src/design.rs`（token 与共享控件）、`src/glass.rs`（玻璃材质）、`src/shell.rs`（桌面格局与侧栏）、`src/player.rs`（悬浮 dock 与队列）、`src/appearance.rs`（设置）和 `src/main.rs`（窗口）为准；本文件 frontmatter 是机器可读层，二者冲突时以代码为准，并回来更新本文件。

## Colors

配色是单主题深色系统，没有浅色主题。底色是墨黑，文字分三级，交互强调只有星蓝；心红只留给收藏。其余颜色要么来自专辑封面的运行时环境色，要么是品牌与状态识别色。完整色值以 YAML frontmatter 为准，下表只建立"代码常量 ↔ token"的对应关系。

| 代码常量 | YAML token | 角色 |
|---|---|---|
| `FG` | `starlight` | 主文字、标题、图标悬停 |
| `DIM` | `mist` | 次级说明、默认图标 |
| `QUIET` | `slate` | 分区标签、最弱的辅助信息 |
| `ACC` | `sky-accent` | 唯一交互强调 |
| `HEART` | `heart-rose` | 收藏专用 |
| `BASE` | `ink` | 应用底层背景 |
| `PANEL` | `panel` | 面板、设置分组、浮层退路 |
| `WINDOW` | `window` | 窗口/对话框与次级表面 |
| `CONTROL` / `CONTROL_HOVER` / `CONTROL_ACTIVE` | `control` / `control-hover` / `control-active` | 原生控件 inactive / hovered / active |
| `DOCK_FALLBACK` | `dock-fallback` | 无法采样背景时的实色 dock |
| `GLASS_TINT` | `glass-tint` | dock 玻璃内染色 |
| `OPTION_SELECTED` | `option-selected` | 选项列表选中底 |
| `GLASS_HIGHLIGHT` | `glass-highlight` | 前景玻璃指针高光冷色 |
| `ARTWORK_FALLBACK` | `artwork-fallback` | 没有封面时的蓝灰底 |
| `NOTICE` | `notice` | 提示条/通知表面 |
| `SERVICE_MINT` | `service-mint` | QQ 音乐服务/成功小标记 |
| `CLOSE_RED` | `close-red` | 窗口关闭按钮悬停 |
| `WARNING` | `warning` | 错误/警告文字，不铺大面积 |
| `ON_BRIGHT` | `on-bright` | 亮色主按钮上的反色文字 |
| `ON_ACCENT` | `on-accent` | 星蓝主按钮上的深色文字 |
| `BRAND_BLUE` / `BRAND_VIOLET` / `BRAND_PINK` / `BRAND_WARM` | `brand-blue` / `brand-violet` / `brand-pink` / `brand-warm` | 品牌五色条（连同 `ACC`） |
| `WHITE` | `white` | 主按钮高亮、反色文字、alpha 叠加 |

圆角、字号、间距、控件高度、图标尺寸、动效与 dock 材质同样由 `src/design.rs` 的 token 驱动：`RADIUS_WIDGET` (10) / `RADIUS_PANEL` (18) / `RADIUS_DOCK` (29) / `RADIUS_SMALL` (6) / `RADIUS_BADGE` (7) / `RADIUS_ROW` (10) / `RADIUS_CARD` (12) / `RADIUS_INPUT` (18) / `RADIUS_CAPSULE` (23)；字号档 `TYPE_PAGE` (28) / `TYPE_SECTION` (20) / `TYPE_EMPTY_TITLE` (19) / `TYPE_ROW` (15) / `TYPE_INPUT` (16) / `TYPE_CARD` (14.5) / `TYPE_UI` (14) / `TYPE_META` (13) / `TYPE_CAPTION` (12.5) / `TYPE_NOTE` (12) / `TYPE_TINY` (11)；字重 `WEIGHT_REGULAR` / `WEIGHT_MEDIUM` / `WEIGHT_BOLD` (0 / 1 / 2)；间距 `SPACE_2` / `_4` / `_8` / `_12` / `_16` / `_24` / `_32`；控件高度 `CONTROL_HEIGHT` (36) / `CONTROL_HEIGHT_COMPACT` (34) / `CONTROL_HEIGHT_SMALL` (32)、输入框 `INPUT_HEIGHT` (42) / `INPUT_HEIGHT_COMPACT` (40)；图标 `ICON_PILL` (17) / `ICON_BUTTON` (18) / `ICON_SMALL` (16) / `ICON_MEDIUM` (20) / `ICON_EMPTY` (28)；页面节奏 `PAGE_TITLE_Y` (20) / `SECTION_HEADING_HEIGHT` (40)；动效 `MOTION_FAST` (0.12) / `MOTION_STANDARD` (0.24) / `MOTION_ENTER` (0.34) / `MOTION_EXIT` (0.26)；以及 `DOCK_*` 几何/阴影/玻璃参数、`dock_glass_fill()` 与 `queue_surface()`。组件只引用这些 token，不写新的颜色、圆角、字号、间距或材质字面量；材质细节见 Elevation & Depth 与 YAML 的 `glass` 段。

歌曲行统一由 `design::RowMetrics` 计算：序号 x=left+19、封面 36/38 起于 left+38、曲名 x=left+87、时长列宽 56、⋮ 菜单中心 right−42、收藏心形再向左 37；元数据可用宽度 ≥570 时歌手 / 专辑分列（标题区 0.46 / 0.69），否则在曲名下方两行堆叠。曲库行、QQ 推荐、搜索结果、排行榜与公开歌单详情共用同一组度量，QQ 行只有 ⋮ 菜单、无红心。页面标题、分区标题、空状态与加载态分别通过 `design::page_title`、`design::section_heading`、`design::state_message`、`design::loading_state` 绘制；行悬停/激活/按下底色统一由 `design::row_highlight` 给出。

### Primary
- **星蓝（`sky-accent`，代码 `ACC`）**：唯一允许表示"可交互/当前"的高亮色。用于激活导航的图标与文字、键盘焦点环、滑轨已播部分、链接、主操作按钮的高亮、播放进度强调。一屏内面积要小，优先给状态而不是装饰。

### Secondary
- **心动玫瑰（`heart-rose`，代码 `HEART`）**：只用于收藏（红心）激活态及其直接相关的统计强调。不得用于错误、删除、警告或主操作；删除确认另走危险样式，不借用这个颜色。

### Tertiary
- **服务薄荷（`service-mint`）**：QQ 音乐服务图标与登录可用状态的识别色，只做小图标/小标记，不进入大色块。
- **品牌五色（`brand-blue`、`brand-violet`、`brand-pink`、`brand-warm` + `sky-accent`）**：侧栏 5 根竖条标识的固定顺序色（条宽 3.8、高 10/19/27/17/9、间距 5.4、圆角 2），只在品牌标识处使用。

### Neutral
- **墨黑（`ink`，代码 `BASE`）**：最底层背景，也是最大面积的"房间"。
- **面板（`panel`，代码 `PANEL`）**：主内容容器、设置分组、队列与弹层的实色退路。
- **窗面（`window`）**：egui 窗口/对话框的填充底色，比面板略亮一档。
- **三级文字**：`starlight` 用于标题与正文；`mist` 用于说明、副标题和默认图标，图标悬停时升到 `starlight`；`slate` 只用于分区标签和可牺牲的辅助信息。
- **控件三态（`control` / `control-hover` / `control-active`）**：原生控件的 inactive / hovered / active 填充，逐级变亮，属于深色主题的"越高越亮"。
- **浮层材质（`glass-tint` / `dock-fallback` / `queue-surface`）**：dock 的玻璃内染色、无玻璃时的实色 dock、队列浮层的半透明底（代码 `queue_surface()`，混合星蓝的 `panel` 近似值）；dock 回退填充见 `dock_glass_fill()`。
- **封面兜底（`artwork-fallback`）**：没有封面时的蓝灰底；实际页面会把专辑主色带进环境光，环境光不算强调色。
- **白（`white`）与关闭红（`close-red`）**：`white` 用于高亮主按钮与反色文字；`close-red` 只用于窗口关闭按钮悬停。

### Named Rules
**The One Accent Rule.** 星蓝是全应用唯一"可交互"的高亮色。一屏内它只出现在当前导航、焦点、进度和主操作上；封面与环境色不属于强调色，不得从封面色里提取新的交互色。

**The Heart-Only Rule.** 心红只表示收藏。错误提示用文字、图标与位置表达，不靠红色；删除的危险态只在确认步骤出现。

**The Three-Step Text Rule.** 文字只用三档：`starlight` → `mist` → `slate`。不得自造第四档灰；要变弱就用 `slate`，要强调就加字重或字号，不要加颜色。`slate` 只允许放在 `ink`、`panel`、`dock-fallback`、`queue-surface` 上。

**The Measured Overlay Rule.** 悬停、按下、选中统一用白色 alpha 叠加（悬停 15/255≈6%，按下 25/255≈10%，选中导航 14% 星蓝），叠加后按最终合成色重算对比度。禁用态用更淡的颜色，不用 `opacity` 把底板一起变淡。

**The Contrast Floor Rule.** 正文、标签、占位文字不低于 4.5:1；大字（≥24px 或 ≥18.66px 粗体）、有含义的图标和焦点环不低于 3:1，均按最终像素计算。已知不达标的组合必须避开：`mist` 在 `control-active` 上约 4.08:1，`slate` 在 `control-hover`/`control-active` 上约 3.33/2.78:1，`heart-rose` 在 `control-hover` 上约 3.82:1；`heart-rose` 只做 ≥3:1 的图标或深底上的文字。玻璃上的文字按动态背景的最暗和最亮各测一次，玻璃内最弱的文字也必须达到 4.5:1（大标题 ≥3:1）。

## Typography

**Display Font:** 内置 MiSans Bold，回退 Microsoft YaHei（`msyhbd.ttc`）
**Body Font:** 内置 MiSans Regular / Medium，回退 Microsoft YaHei（`msyh.ttc`）
**Label/Mono Font:** 与正文同一字体；没有单独等宽字体，时间码与数字使用等宽数字（tabular figures）

**Character:** 中性、清晰、略带几何感的无衬线，中文优先。MiSans 提供三档字重（400 / 500 / 700），三份原字体文件位于 `resources/fonts/` 并由 `src/design.rs` 通过 `include_bytes!` 内嵌，运行时只接受含"歌"字字形的字体；内置字体不可用时才从系统字体目录回退微软雅黑，其余缺字由 egui 默认字体补足。原生渲染通过平台字体度量（`typography::set_platform_metrics`）排版。

**字号刻度：** 界面外壳只用令牌档位：11（`TYPE_TINY`）、12（`TYPE_NOTE`）、12.5（`TYPE_CAPTION`）、13（`TYPE_META`）、14（`TYPE_UI`）、14.5（`TYPE_CARD`）、15（`TYPE_ROW`）、16（`TYPE_INPUT`）、19（`TYPE_EMPTY_TITLE`）、20（`TYPE_SECTION`）、28（`TYPE_PAGE`）；沉浸页的 23.5×unit 与歌词层（逐字/对齐/浮窗）保留各自的排版刻度。主要档位是 12 / 14 / 16 / 20 / 28；40px 当前没有使用，不列入基线；不得在组件里写新的字号字面量。

### Hierarchy
- **Page title（28 / 700）`page-title`**：设置、个人服务器、QQ 音乐等整页标题，左上对齐（`design::page_title`）。
- **Immersive title（23.5 × unit / 700）`immersive-title`**：沉浸播放页的曲名，艺术家一行 20.5 × unit。
- **Queue title（20 / 700）`queue-title`**：播放队列等浮层的标题。
- **Dialog title（21–22 / 700）**：查找歌词、登录、绑定等对话框标题；直接沿用 egui 对话框的标题层级。
- **Section heading（20 / 700）`section-title`**：页面区块标题（歌曲列表、推荐模块、歌单分区），后接 13 / 400 `mist` 说明内联（`design::section_heading`）；设置分组标题与侧栏导航为 15 Medium。
- **Empty title（19 / 700）**：空状态与错误主句；空状态说明 14 / 400 `mist`，加载态 15 / 500 `mist`，由 `design::state_message` / `design::loading_state` 绘制。
- **Row title（15 / 500）**：歌曲行曲名、设置项标题、导航文字。
- **Card title（14.5 / 500）**：歌单卡片双行标题（`design::two_line_title`）。
- **UI（14 / 400–500）`ui`**：胶囊按钮文字（Medium 14）、设置说明行、二级行；输入框内容 16 / 400（`TYPE_INPUT`）。
- **Metadata（13 / 400）`caption`**：列头、时长、计数、说明文、状态提示。
- **Caption（12.5 / 400）**：堆叠的歌手/副标题；播放时间码 12.5 / 500 等宽数字。
- **Label（12 / 500）`label`**：侧栏分区标签、小标签；快捷键键帽与徽标 11 / 500（`TYPE_TINY`）。

### Named Rules
**The Three-Weight Rule.** 只用 `WEIGHT_REGULAR` / `WEIGHT_MEDIUM` / `WEIGHT_BOLD` 三档（400 / 500 / 700）。Medium 用于激活标题、按钮和设置项标题；Bold 用于页面、分区、空状态、沉浸、队列和对话框标题；正文不用 Bold，也不用斜体和大写变形。

**The Ellipsis Rule.** 所有单行标签走共享的 `LabelLayout::single_line`：超长省略号截断并附完整文本 tooltip；双行标题用 `two_line_title`。不要靠缩小字号把字塞进去。

**The Embedded-Face Rule.** 界面字体随应用分发：`resources/fonts/` 的三档 MiSans 原文件保持未修改，许可文本同目录保存，安装包附带的 `THIRD_PARTY_NOTICES.txt` 列出内置字体与许可；源码包含同样字体原文件与许可。设置页注明使用 MiSans 并链接到字体主页。不得拆包字体单独分发；内置字体不可用时回退微软雅黑，其余缺字使用 egui 默认字体，不要用图标字体冒充文字；中文不做额外字距（letter-spacing 0），不使用全大写装饰。

## Layout

一个无系统标题栏的自绘桌面窗口：顶部 78px 是标题栏区，左侧 174–228px 侧栏，右侧内容区，底部一块悬浮 dock 覆盖在滚动内容之上。所有尺寸是逻辑像素，随 DPI 缩放。

### 窗口
- 默认尺寸 1230×790，最小内部尺寸 884×600；`decorations(false)`、`transparent(false)`。
- 标题栏拖拽区为 `(1, 1, 宽−128, 66)`，模态层（账户、设置选项）打开时禁用拖拽。
- 窗口按钮 36×30，中心在 `right−107+n×40`、`y=37`；最小化/最大化/关闭依次排列。

### 侧栏
- 宽度 `clamp(宽×0.174, 174, 228)`；内边距 12。
- 品牌"Luma Music"在 `left+22, y=37`，18 Bold（宽 <192 时 16）；分区标签 12 Medium `slate`，位于首行上方 18px，文案为"音乐服务 / 我的音乐 / 我的歌单"。
- 导航行高 `stride−2`，`stride = round(38 + 4×room − 6×tight)`（随窗口高度在 38–42 之间增长，`room = clamp((高−504)/160, 0, 1)`；侧栏高 <456pt 时以 `tight = clamp((456−高)/48, 0, 1)` 再压缩到最小 30），行内图标 19 位于 `x+22`，文字 15（歌单 14）位于 `x+44`。
- 分区顺序：音乐服务（QQ 音乐等）→ 我的音乐（收藏、最近、统计等）→ 我的歌单 → 设置（贴底）。服务区距顶部 `round(96 + 8×room − 12×tight)`，歌单区在服务区两行之后留 `gap = round(34 + 8×room)`；歌单行高 34、行距 2。
- 侧栏总高 = `窗口高−104`：设置行永远停在 dock 上方，不被浮岛盖住。

### 内容区
- 内容矩形：`x = 侧栏宽+pad`，`y = 78`，`宽 = 窗口宽−侧栏宽−2×pad`，`高 = 窗口高−86`，其中 `pad = clamp(窗口宽×0.029, 24, 52)`。
- 页面一直画到窗口底部，让浮岛背后有真实内容；可滚动列表底部统一留 104px（`DOCK_CLEARANCE`），保证最后一行能滚到 dock 上方。
- 页面头部与标题同一行：标题 28 Bold，操作胶囊高 36。曲库页"添加"胶囊 108×36 位于 `right−298`；搜索框宽 `clamp(正文宽×0.48, 306, 416)`，并且至少与"添加"保持 48px 间距。

### 首页与沉浸页
- 首页横幅高 `clamp(正文高×0.30 + 32, 156, 274)` 且不超过正文宽×0.31；列表从横幅底 + `clamp(横幅高×0.10, 16, 24)` 开始。
- 沉浸页内边距 `pad = clamp(高×0.16, 26, 44)`；曲名字号缩放系数 `clamp(高×0.18, 28, 42)`；封面边长 `min(高×0.8, 宽×0.28)`，位于 `right−pad−0.91×边长`；播放按钮 102×36、进入按钮 124×36。
- 封面圆角：首页 `clamp(边长×0.065, 7, 14)`，dock 内 11，沉浸页从 `8×比例` 过渡到 `clamp(封面宽×0.041, 9, 27)`。

### 底部浮岛（dock）
- `margin = clamp(窗口宽×0.028, 24, 46)`；岛宽 `min(窗口宽−2×margin, 1320)`；高 82；距底 16；水平居中；圆角 29。见 Components 的 Dock 一节。
- 队列浮层在 dock 上方右对齐，宽由 dock 宽度决定，面板圆角 18、内缩 15；点击侧栏底以上的外部区域关闭。

### 设置
- 页标题 28 Bold 在 `top+20`；头部操作胶囊 136×36（"找回文件"，`right−292`）与 148×36（"批量匹配歌词"，`right−148`）在 `top+1`；正文从 `top+48` 开始。
- 分组间距 12、左右留白 16；分组标题区高 32（图标 18、标题 15 Medium），内容区圆角 18；行高 `clamp(floor((视口高−2×32−12−10)/8), 58, 68)`（按音频输出 2 行 + 外观与动态 6 行共 8 行取整）；分组内缩 16（宽 <740）或 20；行间分隔 1 物理像素白 alpha 23。
- 设置控件列宽 `clamp(行宽×0.62, 386, 432)`；每行标题 15.5 Medium（中心上方 10px）、说明 13 `mist`（中心下方 11px）。

### QQ 音乐页
- 页标题 28 Bold 在 `top+20`；操作胶囊高 36 在 `top+1`，间距 8（音质 94、导入歌单 116、账号 148/170），均为暗色普通胶囊、不用主按钮亮底。
- 分区标签复用设置页的分段玻璃滑轨 `GlassTabRow`（推荐/搜索/排行榜/本机歌单，宽 `min(页面宽, 384)`，高 38 或紧凑 36）；「每日推荐」「我的歌单」91×34 贴右并与滑轨垂直居中，仅在剩余空间 ≥192 时出现。
- 推荐流（无打开的歌单详情且有当前曲目时）顶部保留与曲库首页相同的正在播放横幅：高 `clamp(内容高×0.28+24, 136, 214)` 且不超过 `宽×0.31`，下方间距 14–22；封面与「沉浸播放」进入沉浸页，返回时回到 QQ 音乐页并与封面交叉淡出。没有当前曲目时推荐流占满整页。
- 页面内容最大宽 1840 并水平居中；宽屏下推荐、专属、歌单与播客网格按可用宽度自动增加列数（目标卡片宽 130–190，最多 9 列），避免 4K 窗口把四张推荐卡拉成整屏海报。默认窗口推荐网格保持 4 列；窄窗仍退回 2–4 列与两行歌曲元数据。
- 推荐流与歌单详情按曲库排版：模块标题 20 Bold + 13 `mist` 说明同行内联，右侧「播放全部」106×34；歌曲行由 `RowMetrics` 统一（38 封面、13 `quiet` 序号、悬停/播放中换成播放图标、15 Medium 曲名、歌手/专辑分列或窄宽两行堆叠、13 时长右对齐、⋮ 菜单），悬停/激活/按下底色与焦点环沿用 `row_highlight` / `focus_ring`。QQ 歌曲行（推荐流模块/分组歌曲、公开歌单详情、排行榜与本机歌单、搜索结果）从 `QqSong.album_mid` 经 `qq_feed::Albums` 加载真实专辑封面（38 圆角 6，`home::row_cover`）；`album_mid` 为空或校验失败时退回按 mid 取色的音符占位块，不请求畸形封面 URL。
- 搜索框（高 42/40）与「搜索」主胶囊沿用玻璃搜索框样式；搜索结果行同样走 `RowMetrics`（双行曲名/歌手，可用宽度 ≥420 时右侧显示专辑列），行尾保留找歌词（92×32 胶囊）、云端收藏（32 图标按钮）与主操作胶囊（本地播放 / 搜索歌曲 / 播放 / 复制分享，高 32，紧凑窗口下图标按钮化），⋮ 菜单调用 `qq_song_menu::show_at` 对齐同一列。
- 排行榜、公开歌单与歌单详情歌曲行共用同一行布局；本机歌单页的选择器是令牌化下拉（`qq-lists`：行高 34、行悬停白 alpha 15/25、聚焦环 10、弹层最小宽 240、项间 2），不使用 egui 默认 ComboBox 外观。

### 最小窗口、长语言与缩放
- 884×600 是布局下限。侧栏 174、搜索框 306、设置控件列 386 是三组最窄值；设计新页时按这些下限验证，任何依赖更宽窗口的布局都是缺陷。
- 1366×768 在 150% 缩放下可用工作区约 911×512，低于最小高度 600。`src/main.rs` 启动时用 `fit_window` 把默认窗口（1230×790）与最小尺寸（884×600）钳制到主屏工作区（`SystemParametersInfoW(SPI_GETWORKAREA)` 除以 DPI 缩放，逻辑点）；侧栏 `SidebarLayout` 在侧栏高 <456pt 时压缩行高（最小 30）与品牌偏移（最小 84），使「新建歌单」仍落在导航与「设置」之间，不重叠。911×512 逻辑窗口实测：页头、标题栏按钮、dock、设置页与侧栏全部可见。
- 页面绝不允许横向滚动条；文本超长走省略号 + tooltip（见 Typography）。

### Named Rules
**The Floating Dock Clearance Rule.** 任何可滚动页面底部必须留 104px 空白，让最后一行能滚到 dock 上方；dock 只能覆盖背景，不能永久盖住不可滚动的操作。

**The 884 Floor Rule.** 884×600 是布局下限；新页面必须通过 174 / 306 / 386 三组最窄值验证，低于这些值的窗口不发布。

**The Single Island Rule.** 同一时间只允许一个自由悬浮的玻璃岛（底部 dock）。其他浮层（队列、菜单、对话框）用紧贴语义的面板，不再叠第二块自由漂浮的玻璃。

## Elevation & Depth

深度来自三层：声场底 → 色调面板 → 玻璃。不是靠阴影堆层级；阴影只围绕玻璃和封面，用来把材质从背景里托起来。

### 层次
- **0 层 · 声场**：`ink` 底色；专辑环境光只作为很低的亮度场，不承载文字。
- **1 层 · 面板**：`panel`、`window` 实色表面或同色调的平面分组；用亮度差和 1px 内沿白线分层。
- **2 层 · 玻璃与封面**：底部 dock、队列、搜索框、导航选中、设置分组，以及封面。只有这一层允许出现模糊和明显阴影。

### 玻璃材质基线
- **原生分辨率 GPU 液态玻璃引擎（`src/glass_gpu.rs` + `src/glass.wgsl` + `src/glass.glsl` + `src/glass.rs`）**：在 Direct3D 12（wgpu）与 OpenGL（glow）后端下，所有玻璃面均以物理像素全分辨率在 GPU 上着色，并直接复用 `miuix::MATERIAL_WGSL` 的连续超椭圆距离场（`miuix_glass_sdf`、1.1× 拐角延伸）、解析梯度（`miuix_glass_gradient`）、边缘坡度（`miuix_edge_slope`）与柔和投影（`miuix_glass_shadow`），不再走旧的低分辨率全屏 CPU 软件模糊或 7 层折线网格。
- **紧裁切背景捕获 + 多阶段 GPU 模糊**：dock（`DOCK_GLASS_FIELD` 144px / `DOCK_GLASS_MARGIN` 48px）与打开时的队列浮层（`glass::overlay_live`）只捕获表面外扩 28–30px（`*_CAPTURE_PAD`）的紧裁切区域（0.48–0.50 纹素/逻辑点，对 ≥16px 模糊数学无损且单帧栅格化 <0.4ms）；内容静止时命中形状快照直接复用 GPU 纹理（0ms CPU 捕获、0 次空闲重绘），滚动时同步逐帧更新不降画质、不生成工作线程。wgpu 端对捕获纹理执行两级可分离高斯模糊（9-tap 双线性优化）加半分辨率宽幅环境光散射（`wide_tex`），使滚动文字与封面化作丝滑光带而不穿透干扰控件；外沿约 18–20pt 弯月面应用 Snell 折射（IOR 1.50）、微弱色散（1.2–1.6pt）与更清晰的边缘液态反光（`edge_clarity`），配合 1 物理像素左上星光主高光 + 右下冷蓝回光 + 顶部穹顶轻反光 + 指针焦散 + 三角抖动防色带。
- **自适应对比度染色**：玻璃着色器按折射后局部亮度自动增强深色暗晶染色（`adaptive = tint_strength + 0.28 * smoothstep(0.28, 0.85, luma)`），在暗色列表上保持通透，遇到纯白封面或亮色壁纸时自动加深，确保前景文字与图标稳定 ≥4.5:1。
- **共享画布源（自定义背景）与无背景暗晶玻璃**：有自定义背景时，`desktop()` 将背景图 + `background_scrim()` 按背景版本号与窗口尺寸在 GPU 缓存一次（`CANVAS_SLOT_KEY`，变更或缩放时才刷新，静止时 0 次重绘与 0ms CPU 开销），设置分组卡片、曲库/QQ 搜索框、分段标签轨道（`glass::segmented_track`）全部零拷贝采样同一份 GPU 模糊画布；未设背景时，所有面板、导航选中、场景选择器、提示条与桌面歌词浮窗走同一 GPU 暗晶超椭圆着色器（含顶部冷光深度渐变、双边 Fresnel 高光与柔和投影）。侧栏背景向下平滑过渡至窗口底部并配 1 物理像素渐隐竖线，彻底消除 dock 上方的矩形断层。
- **透明窗口浮岛（桌面歌词）**：`src/lyric_layer.rs` 在离屏 wgpu 渲染器内独立注册 `glass_gpu::init_offscreen`，桌面歌词通过 `glass::floating` 获得原生分辨率 GPU 超椭圆液态玻璃并关闭外投影（`shadow: None`），圆角外完全透明无黑边。
- **0.9.2 缺失纹理恢复与降级退路**：捕获前预扫描形状引用的非图集纹理；若封面尚未登记到 CPU 副本表（`backdrop_images()`），保留上一帧已上传的 GPU 折射纹理并在 50ms 后重试，绝不退回平涂闪烁。关闭玻璃（`--no-glass`）或无头测试时整体切换为实色退路（dock 用 `dock-fallback` 圆角 29 + 1px 白 alpha 22 内描边，队列/面板用 `panel` 圆角 18 + 1px 白 alpha 20 内描边），几何尺寸完全不变。

### Shadow Vocabulary
- **封面（首页）**：黑 alpha 105、偏移 y 6、模糊 21、扩散 1，外加 1px 白 alpha 44 描边。
- **封面（沉浸页）**：多层同心阴影（按量化尺寸缓存网格，稳态零重绘）+ 每物理像素 1px 白 alpha 37 描边。
- **Dock 玻璃**：Miuix 柔影黑 alpha 118、偏移 y 18、模糊 88、dispersion 1.75（`DOCK_SHADOW_*` token）叠加紧贴底沿的接触影。
- **队列与面板玻璃**：GPU 着色器内按超椭圆 SDF 同步绘制柔和投影与接触影；桌面歌词透明浮窗禁用外影。

### Named Rules
**The Glass-is-a-Material Rule.** 玻璃必须同时具备"真实背景采样 + 模糊 + 双边高光 + 描边"；拿不到背景就整体切换为实色退路，不允许同一块界面一半玻璃一半灰板。

**The No-Grey-Inside Rule.** 玻璃内部只用半透明表面；任何不透明灰底或灰色选中块都算缺陷，换成白色或强调色的 alpha 叠加。

**The Lit-Not-Raised Rule.** 静止表面不靠膨胀阴影表达层级，层级由基色与亮度差区分；阴影只出现在封面和玻璃边缘。

## Shapes

- 圆角语言是"柔和的硬件"而不是大圆角泡泡：键帽、缩略图与封面占位 6（`RADIUS_SMALL`），列头与小徽标 7（`RADIUS_BADGE`），控件默认与行高亮/焦点环 10（`RADIUS_ROW` / `RADIUS_WIDGET`），导航底 11，歌单卡片 12（`RADIUS_CARD`），搜索框与浮动面板 18（`RADIUS_INPUT` / `RADIUS_PANEL`），胶囊搜索框 23（`RADIUS_CAPSULE`），dock 29（`RADIUS_DOCK`），胶囊 999（品牌条圆角 2）。
- 封面使用独立圆角：主页 `clamp(边长×0.065, 7, 14)`，dock 内 11，沉浸页最大到 27；不要用统一的 18 圆角。
- 描边：表面内沿用 1px 白 alpha 20–44；玻璃边为 1px 白 alpha 78；行分隔为 1 物理像素白 alpha 23；封面描边 1px 白 alpha 44（首页）或 37（沉浸页）。
- 品牌图案只能出现三处形态：侧栏 5 根竖条（宽 3.8、高 10–27、间距 5.4、圆角 2）、应用图标、加载/过渡中的少量点。不要把条状图案放大成装饰。
- 圆角与内容裁剪：封面按 `image_rect` 的 UV 焦点裁切保持比例；列表缩略图 6；所有裁切保持内沿描边不被切掉。

### Named Rules
**The Corner-Not-Bubble Rule.** 只有 dock（29）与胶囊（999）使用大圆角；内容块最多 18，不要给每张卡片都套 24px 以上的圆角。

## Components

### Buttons（胶囊）
- **Shape：** 胶囊，圆角 = 高/2；文字 `TYPE_UI` 14 Medium，图标 `ICON_PILL` 17；高度按层级取令牌：页面操作与头部 `CONTROL_HEIGHT` 36（如进入沉浸 102×36 / 124×36、头部工具 136–148×36），分区级与面板操作 `CONTROL_HEIGHT_COMPACT` 34（播放全部 106×34、每日推荐 91×34），行内小操作 `CONTROL_HEIGHT_SMALL` 32（找歌词、队列项操作等）。
- **Bright primary：** `button-primary` → hover/focus `button-primary-hover`；文字 `on-bright`。用于页面唯一主操作（播放、登录确认等），一屏最多一个。
- **Translucent secondary：** `button-secondary` → hover/focus `button-secondary-hover`；文字 `starlight`。用于进入沉浸、批量匹配歌词等工具操作。
- **状态：** 按下时表面向内收缩 1px；禁用用更淡的文字与填充（不用整体 opacity），仍能辨认；焦点用星蓝环（见 States & Accessibility）。
- **不要** 给普通按钮加阴影或渐变；层级来自亮度和位置。

### Icon buttons
- 最小点击区 28×28（`max(图标+12, 28)`）；悬停画圆形白 alpha 22；按下图标缩到 0.91；悬停时 `mist` 图标升到 `starlight`；始终带 tooltip。
- 窗口按钮 36×30、圆角 7、悬停白 alpha 24（关闭为 `close-red` 底 + 白图标），图标描边约 1.35px。
- 图标一律用 Miuix 符号字形，权重 410；不要用 emoji 或位图图标。

### Navigation（侧栏）
- 行圆角 11；激活行：星蓝 14% 玻璃底（`nav-item-active`）+ 左侧 3×16 星蓝竖条（圆角 1.5）+ 星蓝图标与文字；悬停白 alpha 15，动画 0.12s（减少动态时直接切换）；按下白 alpha 25。
- 未激活文字：普通项 `starlight` ×0.86，当前路径 `starlight`，歌单 `mist`；激活项用星蓝。激活项的图标与文字用 Medium，未激活 Normal。
- 图标 19 位于 `x+22`；文字 15（歌单 14）位于 `x+44`；分区标签 12 Medium `slate`，在首行上方 18px。

### Search field
- 高 36、圆角 18；默认填充白 alpha 13/255（frontmatter 记为 5%），悬停白 alpha 19/255；玻璃开启时由 `glass::surface`（有自定义背景时走画布真实玻璃，否则轻量 mesh）提供底与高光，形状不变。
- 占位文案"搜索曲库，按回车搜 QQ 音乐"用 `mist`；左图标 18 在 `left+20`；右端 `Ctrl K` 键帽 44×22、圆角 6、11 Medium `mist`；清除图标 18 在 `right−20`；尾部预留 40–62px。
- 焦点：外圈星蓝描边 + 图标转星蓝；文本 14、`starlight`。

### Queue panel（播放队列）
- 圆角 18，底色 `queue-surface`（半透明）或 `panel` 实色退路；玻璃开启时由 `glass::overlay` 提供（有自定义背景时采画布真实玻璃，否则轻量 mesh 高光 0.5，减少动态 0）；内缩 15；标题 20 Bold。
- 队列条目沿用曲库列表的标题/副标题层级；封面圆角 11；右侧时长用 `clock`。
- 打开时浮在 dock 上方、右对齐；点击侧栏底以上的外部区域关闭；不拦截 dock 操作。

### Settings groups
- 分组圆角 18：玻璃开启时底色由 `panel` 混入 5% 星蓝后整体压到 85%，高光 0.24（减少动态 0）；有自定义背景时同一 geometry 改由 `glass::surface` 从画布采样真实玻璃；否则 `panel`。
- 每行：标题 15.5 Medium `starlight`、说明 13 `mist`；控件列宽 `clamp(行宽×0.62, 386, 432)`；行高 58–68；行间 1 物理像素白 alpha 23；内缩 16/20。
- 「外观与动态」六行：液态玻璃、音频响应强度、沉浸帧率、减少动态效果、稳定刷新、背景图片。背景图片行有图时显示「已设置：<文件名>」并排 `清除`（72×32）与 `选择图片`（112×32）两个胶囊，空态只留 `选择图片` 与说明「选一张本地图片铺满应用；不选则使用纯色」；选择走系统文件对话框（PNG/JPEG/WebP/BMP/GIF），写入 `settings.background`。
- 分组标题：图标 18 星蓝、标题 15 Medium `starlight`，标题区 32 高。
- 页面滚动启用 overscroll 与动画时长（减少动态时关闭）；设置行内可点区域扩展到 `(8, −3)` 以覆盖整行，但键盘焦点只留在原生控件上。
- 「软件更新」：自动检查开关（默认开启，只查询 GitHub Releases 最新稳定版，不自动下载安装）、当前状态、发布说明、安装包大小与下载进度；「查看发布」打开版本页，「检查更新 / 下载更新 / 取消 / 安装并重启」随状态切换。下载只使用最近一次检查返回的 GH 资产地址与 SHA-256，校验通过才提供安装；安装交接给静默安装器并保留 `LumaData`，失败说明欠什么和下一步。

### Dock（签名组件）
- **几何：** 见 Layout；`margin = clamp(窗口宽×0.028, 24, 46)`，岛宽上限 1320，高 82，底距 16，圆角 29。
- **材质：** 有背景采样时走 Miuix 玻璃（参数见 Elevation & Depth），采样失败时的回退填充为 `dock_glass_fill()`（`rgba(30, 34, 45, 232)`）；无背景采样时实色 `dock-fallback` + 1px 白 alpha 19 内描边，几何不变。所有数值来自 `design.rs` 的 `DOCK_*` / `RADIUS_DOCK` / `GLASS_TINT` token。
- **内容：** 左侧封面（圆角 11）+ 曲名/艺术家；播放键点击区 46×46；歌词按钮在 `right−67`（图标 19，激活时 32 直径圆底、星蓝 14%）；沉浸播放入口在 `right−29`（图标 20）；音质与音量控件在右侧；进度与音量共用一条 `rail_input`。
- **滑轨：** 轨道高 `基准 + 3×手柄高`、圆角 6、底白 alpha 51、已播部分填充、手柄纯白、圆角 6；悬停/拖动动画 0.14s。指针移动只预览目标值，松开时提交；键盘方向键提交进度 ±1%、音量 ±5%，Home/End 到 0/1，每次键盘调整立即生效并读出控件信息。
- **环境光：** dock 附近的环境光只由专辑色场驱动，不承载文字；dock 玻璃阴影跟随窗口位置计算。

### Window chrome
- 自绘标题栏（无系统标题栏）：左侧返回按钮 82×36（x−6，悬停白 alpha 16，圆角 18），中部拖拽区，右侧窗口按钮。
- 窗口按钮 36×30、圆角 7、悬停白 alpha 24，关闭悬停 `close-red`；键盘焦点用 2px 星蓝焦点环（`design::focus_ring`）。
- 模态层（账户、选项）打开时禁用标题栏拖拽；Esc 关闭，焦点回到打开它的控件。

### States & Accessibility
- **键盘焦点：** 每一步都看得见焦点；基线为 2px 星蓝环、距离控件 2px，并在环外垫 1px 深色衬底（`ink×0.9`），保证在同色强调背景上也可见。实现集中在 `design::focus_ring` / `focus_ring_circle`：导航、胶囊、图标按钮、滑块、列表行、曲目行、dock 控件、搜索框与对话框输入共用；MiUix 上游控件自带 1.5px 焦点环，保持上游实现。
- **点击区：** 不小于 24×24；桌面主控件高 32–40；图标最小 28×28；窗口按钮 36×30；胶囊按钮高 36。
- **状态不只靠颜色：** 激活导航同时有左侧竖条；收藏心改变填充；错误与成功带文字或图标；进度用位置 + 数值。
- **不可见不可交互：** 隐藏/退场中的元素不可点、不可 Tab 到；操作后控件消失或禁用时预先指定焦点去向。
- **减少动态：** 关闭背景场景动画、悬停补间、玻璃指针高光与设置页 overscroll，动画时间置 0；去掉位移和缩放，保留短淡变与结果。
- **输入法：** 组字期间 Enter 不触发搜索或提交；焦点回到打开它的控件。
- **对比度：** 按最终合成像素计算；悬停、按下、选中都重新测；封面环境光下玻璃文字按最暗/最亮各测一次。
- **缩放：** 150% 缩放 + 最小窗口不得溢出（见 Layout 的受限说明）。
- **加载/空/错：** 150ms 内不显示加载态，150ms–1s 用骨架或按钮状态，>1s 说明正在做什么，>5s 提供取消；空状态区分首次为空、无匹配、全部完成、加载失败并给出下一步；错误说清没完成什么 + 已知原因 + 现在能做什么，保留输入，错误码放可展开/可复制的详情里。

### Motion
- **时长：** 状态反馈 100–140ms（`MOTION_FAST` 0.12：导航悬停、dock 播放键；滑轨 0.14s）；表面/面板出现与消失 150–250ms（`MOTION_STANDARD` 0.24：首页 hero 悬停左移、设置分组的玻璃显隐）；封面进入 `MOTION_ENTER` 0.34s、返回 `MOTION_EXIT` 0.26s；沉浸歌词与面板切换由语义令牌统一驱动：`MOTION_LYRIC_FOCUS_IN` (0.085s) / `MOTION_LYRIC_FOCUS_OUT` (0.145s) 行焦点非对称阻尼、`MOTION_LYRIC_PLAY` (0.20s) 暂停/恢复亮度与扫光过渡、`MOTION_LYRIC_BROWSE` (0.22s) 景深对焦↔手动浏览切换、`MOTION_LYRIC_SWAP` (0.24s) 远距跳转/换曲离场与错峰入场、`MOTION_COVER_FADE` (0.26s) 换曲封面交叉淡变、`MOTION_PANEL_SWAP` (0.24s) 歌词↔队列右栏交叉过渡。
- **曲线：** 不用线性位移；大位移用两端缓的标准曲线（`cubic-bezier(0.4, 0, 0.2, 1)`），短反馈用 smoothstep/三次缓出（`ease_out_cubic`），不做弹跳；弹性只允许用于按压和拖拽反馈。
- **沉浸歌词动效语言（“潮汐聚焦 · 柔和呼吸”）：**
  - 自然换行走解析临界阻尼弹簧与单调波纹尾随，当前句以非对称指数阻尼平缓脱离景深模糊并伴随极克制的整句轻聚前探（`LINE_FOCUS_SCALE` +0.8%、`tau = 0.22s / 0.28s` 慢速左中锚定缩放），翻译与罗马音滞后约 80ms 柔亮呈现，保持第一眼聚焦主歌词；
  - 逐词强调采用 $C^2$ `smootherstep` 慢速呼吸包络：当前词在 0.28–0.40s 内舒缓膨胀至峰值约 +3.0%（`WORD_SWELL_SCALE`，长词自动限幅避免挤邻）并伴随 ≤ 0.62pt（约 0.93px @150% DPI）的轻柔上浮，中段形成柔和呼吸峰，词尾平滑交接给 0.28s 余辉回落（`afterglow`，接力初值 0.35 连续无断层），杜绝 0.11.1 的快速大幅突跳；
  - 扫光与光晕具备四层柔和光感且进度边界绝不回退：未唱字停在基线亮度（`UNLIT_FLOOR` 0.50，与居中 `synced_base` 峰值对齐，避免进句双倍压暗），当前前沿带随呼吸微调的宽柔边（`SWEEP_SOFTNESS_BASE` 1.48 + 0.34 呼吸展宽）与纯白亮核（1.00），配合单 Mesh 双环柔和光晕（活跃词与前沿较暖较厚，已唱前缀保持 34% 稳定微光，词交接与停顿不归零），余辉自然收束至 0.90 稳定已唱白；连续播放屏蔽 <25ms 音频时钟微抖动，暂停时整行平稳轻压暗至 92% 并缓落微浮/缩放而不移动已唱边界；
  - 慢速逐字扫光增强：当每字时长超过 0.45s（或整词持续 > 0.85s）时平滑启用 slow 通道，快词保持 0.11.3 原样；在当前宽柔边内叠加清晰亮核（`SWEEP_CORE_SOFTNESS` 0.40、权重 0.68 × slowness），0.35s 后以 0.60s 渐入慢词辉光，单 Mesh 16-tap 光晕的半径与亮度提升、字中束流高光与已唱前缀的柔和涟漪（指数衰减），并延长 0.10s 余辉；`glyph_lit` 在字首/字尾精确为 0/1 且严格单调，不回退、不改布局与缩放，减少动态下关闭；
  - 可视区内的点击歌词或近距跳转由屏幕当前位置平滑滑行到位（用户输入滚轮/拖拽立即接管并吸收残余滑移，绝不抢位置）；远距 seek、换曲或歌词晚到不生硬瞬移，改用零拷贝复用的旧行离场残影（150–170ms 淡出轻漂，不携带高亮光标或光晕）+ 新行错峰渐入（每行 18ms，上限 90ms）；
  - 拖动进度条预览时在目标句左侧给出星蓝（`sky-accent`）细光条定位；暂停/恢复与浏览/跟随切换均连续过渡，杜绝单帧亮度与模糊跳变；间奏三点保持连续槽位高度与微弱呼吸光晕；
- 换曲时保持右栏布局不闪空，封面、曲名/歌手与背景环境色同拍过渡；歌词↔队列、歌词分栏显隐与专辑↔视觉场景切换均采用重叠缓动交叉溶解，无中点黑屏断层；封面不随节拍或能量做任何缩放呼吸，只有播放/暂停与布局切换的平滑缩放。
- **封面进出沉浸：** 从被点击的封面（首页 hero、QQ 页正在播放横幅或 dock）起飞的封面 0.34s 标准缓动飞到目标位置，返回 0.26s；首页 hero 封面悬停左移 0.24s smoothstep。进入与退出均在当前页面上做重叠交叉淡变，桌面与场景不做单帧硬切；进入时控制层随 0.34s 揭示线性显现，避免封面落位后页面仍延迟淡入。进入与退出的中途打断均从当前进度无缝反向。正常进入与退出不触发全部场景着色器的后台预热（场景选择器、预览与诊断捕获除外），动画抬升期间暂停排队中的场景编译。
- **桌面歌词与歌词页帧节奏：** 桌面歌词浮窗按 `OVERLAY_FRAME_MS`（33 ms）节拍提交，GPU 读回异步收集；标题、已唱字和指针状态都不变时不重绘。同步歌词行布局按宽度跨帧缓存，窗口最小化时跳过界面重建；所有过渡到达收敛阈值即停止请求重绘。逐字扫光仅对当前句做原地顶点柔和呼吸与单 Mesh 分层柔光，未选中行继续走零拷贝快速路径。
- **连续性：** 从屏幕上当前的值开始，随时能反向、被打断也不跳；比一个控件更大的变化要有离场、入场和连续尺寸。
- **减少动态：** 见 States & Accessibility。减少动态下关闭所有位移、缩放、模糊与错峰动效，仅保留 ≤100ms 轻淡变或即时落位。

## Do's and Don'ts

### Do:
- **Do** 用 frontmatter 里的 token 名字（`sky-accent`、`panel`、`rounded.panel`、`typography.body`）描述设计，组件只用语义 token，不写新的硬编码色。
- **Do** 保持"夜海灯岛"的层次：墨黑声场 → 面板 → 玻璃/封面，层级靠亮度差和 1px 高光，不靠堆阴影。
- **Do** 让同步歌词与听歌统计在版面上有明确位置和最高可读性；界面外壳（侧栏、标题栏、按钮）保持安静。
- **Do** 在滚动页底部预留 104px，让最后一行能滚到 dock 上方；在 884×600、150% 缩放和最长语言下逐页验证。
- **Do** 玻璃只用真实背景采样 + 模糊 + 双边高光 + 描边；拿不到背景就整块切换为实色退路，位置与尺寸不变。
- **Do** 文字对比度按最终像素算：正文/标签/占位 ≥4.5:1，大字/有含义图标/焦点环 ≥3:1；悬停、按下、选中和玻璃上都重量一遍。
- **Do** 键盘每一步都有可见焦点（2px 环 + 深色衬底），点击区 ≥24×24；输入法组字时 Enter 不提交。
- **Do** 尊重减少动态：去掉位移和缩放，保留短淡变和结果；所有动画从当前值开始、可反向、可打断。
- **Do** 用图标的形状/填充和文字共同表达状态；焦点/选中/收藏不能只靠颜色。
- **Do** 用 MiSans 三档字重和 `TYPE_*` 的 11–28 令牌字号档；单行超长用省略号 + tooltip。

### Don't:
- **Don't** 在玻璃里叠不透明灰板或灰色选中块；面板内的小面板不单独模糊，只做约 5% 提亮 + 细线 + 上沿高光。
- **Don't** 用没有背景采样的假透明、渐变塑料或只有模糊没有边缘高光的"滤镜片"冒充玻璃；不要让同一材质在一处透背景、另一处变灰板。
- **Don't** 把星蓝或心红大面积铺开；星蓝只给交互与进度，心红只给收藏；不要用红色系表示错误/删除。
- **Don't** 自造第四档文字灰，或用 `slate` 放在 `control-hover`/`control-active` 上、用 `mist` 放在选中的 `control-active` 上（对比度不达标）。
- **Don't** 用 `opacity` 做禁用态把底板一起变淡；不要用颜色单独区分状态。
- **Don't** 在文字背后放点阵、斜纹等重复图案；不要新增紫蓝渐变块、渐变文字或发光色块（封面环境色除外）。
- **Don't** 给内容块加 24px 以上大圆角或给每张卡片加悬停上浮阴影；只有 dock 和胶囊用大圆角。
- **Don't** 新增 40px 级标题、第四种字重或 `TYPE_*` 之外的界面字号；字号/字重/间距/圆角/控件高度只用已定义 token，缺层级先补 token 再用。
- **Don't** 在页面切换和加载切换上硬切，或给每段内容加入场动画；不要用弹跳做页面过渡。
- **Don't** 让不可见元素仍可点击/可 Tab，不要移除交互元素的键盘可达性，不要在操作后丢失焦点。
- **Don't** 让最后一行永久藏在 dock 后面，也不要在 dock 之外再叠第二个自由悬浮的玻璃岛。
- **Don't** 让布局依赖大于 884×600 的窗口，或假设系统会自己收缩：窗口启动已按主屏工作区钳制（见 Layout），但新布局仍要在 911×512 逻辑窗口下验证不溢出。

> 说明：本文档记录现有设计系统并补齐可执行的底线要求。焦点环基线与工作区钳制已按上表实现并实测；列出的低对比度组合（`mist`/`slate`/`heart-rose` 在 `control-active`、`control-hover` 上）仍是必须避开的已知限制。
