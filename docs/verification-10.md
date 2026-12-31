# Luma Music 0.9.1 验证记录

2026 年 12 月 31 日，Windows x64，Rust 1.100.0，[miuix-rs 1f8c8dc](https://github.com/L1angYun/miuix-rs/tree/1f8c8dc8b852d181b4c9343c300759bf2079c892)，[qm-api-rs 0245f09](https://github.com/YAQMC/qm-api-rs/tree/0245f09606b559005835724e3af0a83b0afe5cb1)。

## 改动

- 设计令牌层（`src/design.rs`）：新增 `TYPE_*` 字号档（11 / 12 / 12.5 / 13 / 14 / 14.5 / 15 / 16 / 19 / 20 / 28）、`WEIGHT_*`、`SPACE_*`、`RADIUS_*`、`CONTROL_HEIGHT*` / `INPUT_HEIGHT*`、`ICON_*`、`MOTION_*` 与 `PAGE_TITLE_Y` / `SECTION_HEADING_HEIGHT`；曲库、QQ 音乐、个人服务器、本机歌单、设置、对话框、歌词工具、播放器与侧栏的字号、字重、间距、圆角、控件高度和动效统一引用这些令牌，清理未使用的 `ON_ACCENT`、`SPACE_48`、`TOOLBAR_GAP` 与 `SCROLL_GUTTER`（保留测试常量）。
- 共享歌曲行几何：`RowMetrics` / `RowTrailing` 统一序号、封面、曲名、时长、收藏与菜单列（窄宽时歌手/专辑两行堆叠，宽屏按 0.46 / 0.69 分列），`row_highlight` 统一悬停、激活与按下底色；`page_title`、`section_heading`、`state_message`、`loading_state` 统一页面标题、分区标题、空/错状态与加载态；`two_line_title` 使用 `TYPE_CARD`。曲库行、QQ 推荐、QQ 搜索结果、排行榜、公开歌单详情与本机歌单行均使用同一套度量。
- QQ 音乐搜索行重做：找歌词 92×32、云端收藏 32 图标按钮、主操作胶囊 104×32（本地播放 / 搜索歌曲 / 播放 / 复制分享；紧凑窗口图标按钮化）、⋮ 菜单通过 `qq_song_menu::show_at` 对齐列，搜索行使用专用 hit ID（`qq-title`、`qq-link`、`qq-find-lyrics`、`qq-play`）；QQ 排名与公开歌单详情同步沿用新行布局。
- 本机歌单页的 egui 默认 ComboBox 换成令牌化下拉（`qq-lists` + `Popup::menu`：行高 34、悬停白 alpha 15/25、聚焦环 10、弹层最小宽 240、项间 2）。
- 首页 hero 悬停左移改用 `MOTION_STANDARD`（0.24s smoothstep），导航悬停、dock 播放键等引用 `MOTION_FAST`，封面进出沉浸引用 `MOTION_ENTER` / `MOTION_EXIT`；`vendor/miuix` 固定提交更新为 1f8c8dc（`PendingGlass` 后台精修、测试与格式修复）。
- 文档：`DESIGN.md` 同步令牌层、`RowMetrics`、标题/空态助手、侧栏压缩公式、QQ 音乐搜索结果行与本机歌单下拉；`docs/build.md`、`README.md`、`docs/platforms.md`、`docs/qm-api-notices.md`、`docs/qq-access.md` 更新到 0.9.1。

## 检查

- `cargo fmt --check` 通过。
- `cargo test --offline`：共享核心 `luma-core` 132 项通过，桌面应用 593 项通过，18 项默认跳过。
- `python -B tools/test_release_boundary.py` 9 项通过；`cargo build --release --offline` 无警告；Releases 构建与安装程序由 `tools/package.py` 从干净检出重新构建，安装器内嵌载荷与发布文件逐字节一致。
- `python -B tools/notices.py checks/third-party.txt` 生成的许可文本与 `dist/THIRD_PARTY_NOTICES.txt` 哈希一致（361 crates，254 段文本）。

## 实机复测

| 项目 | 结果 |
| --- | --- |
| 曲库与各页一致性 | 默认窗口（1845×1185 物理 / 1230×790 逻辑 @150%）实机截图 `checks/pages-home.png`、`pages-settings.png`、`pages-server.png`、`pages-qq.png`、`pages-qq-results.png`、`pages-qq-ranks.png`、`pages-qq-local.png`：页标题、分区标题、胶囊、搜索框、歌曲行与空态风格一致，无重叠或截断 |
| QQ 搜索与推荐 | 搜索「晴天」30 首结果与推荐列表实测：`RowMetrics` 列对齐，行尾找歌词、云端收藏、主操作胶囊与 ⋮ 菜单不重叠且可点击 |
| 曲库首屏与设置 | 曲库首页 hero、歌曲列表与设置页分组可用；个人服务器连接表单与令牌化输入框一致 |
| 安装程序 | 0.9.1 `luma-setup.exe --version` 输出 `Luma Music 安装程序 0.9.1`；静默安装、迁移、快捷方式、注册表、升级、占用文件回滚、卸载（保留 / 移除数据）与重装 E2E 通过 |

## 未验证

- 本机歌单下拉（`qq-lists`）在本轮数据下 QQ 本机歌单为空，未截图验证其展开外观，仅由编译与单元测试覆盖；911×512 紧凑窗口沿用 0.9.0 已通过的布局公式，本轮未重新截图。
- 未逐一验证全部音质档位与 DTS:X 多声道；DTS、AC-4、E-AC-3 播放依赖外置解码组件。
- 桌面歌词与安装程序只在本机 Windows x64、240 Hz 显示器上复测，未在其他分辨率、多显示器与不同 DPI 组合下逐一验证。
- 安装程序与卸载程序未签名，Windows SmartScreen 会提示；首次运行需用户确认。
- 未运行 Clippy（当前工具链未安装 `cargo-clippy`）。
