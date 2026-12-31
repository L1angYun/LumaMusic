# Luma Music 0.9.2 验证记录

2027 年 1 月 1 日，Windows x64，Rust 1.100.0，[miuix-rs 2fee7ce](https://github.com/L1angYun/miuix-rs/tree/2fee7ce0b9ca8f0dbf605754ac9cd523d12eea10)，[qm-api-rs 0245f09](https://github.com/YAQMC/qm-api-rs/tree/0245f09606b559005835724e3af0a83b0afe5cb1)。

## 改动

- dock 玻璃折射丢失修复（`vendor/miuix` 2fee7ce + `src/glass.rs`）：滚动或切换列表后，曲库行的占位图标（`miuix::Music` 等 symbol mask）与 `miuix.glass` 输出依赖的 CPU 图像会被 `generated_textures` 的 256 条上限挤出缓存，软件玻璃采样缺图，dock 只能退回平涂的 fallback。现在生成纹理缓存按 1024 条与 64 MiB 双上限驱逐；symbol mask 与 `miuix.glass` 纹理各自携带 `Arc<ColorImage>`，每次复用与新建都重新登记 CPU 副本。Luma 侧在 dock 采样失败或 `texture_with_at_density` 返回失败时保留上一张折射纹理并写回状态，50 ms 后重试，内容静止后照常走后台 settle 精修恢复全画质，不再退化成普通透明。
- 逐字发光修复（`src/karaoke.rs`）：取消「仅已知时长超过 1 秒且不超过 7 个字的词才发光」的旧门槛，所有带结束时间的音节都按自己的时长发光（`EMPHASIS_FLOOR` 0.55 起，长音最高 1.0）；去掉词结束后前一词以 `release` 残留 0.13 秒继续发亮/放大的逻辑，改为在当前词结束前淡出到 0，下一词从 0 开始，发光不再「退回」前一个字；AMLL 合并后首词起点早于行起点时，光晕从行被选中的时刻起算，行首不再瞬间跳到满强度。
- 在线歌词升级不再打断首句：本地只有逐行、QQ 音乐随后返回逐字时间时，如果当前行已经在播放，升级会等内容切换到下一行（或用户拖动进度、暂停、换歌）后再应用，避免行内把已亮前缀换成逐字扫光时看起来「后退/重新亮一下」。
- QQ 音乐歌曲行真实专辑封面（`crates/luma-core/src/{library,portable,qq}.rs` 与 `src/qq_*.rs`）：`QqSong` 新增 `album_mid`（空串不序列化），由各数据源（原生歌单/目录/发现/手机推荐/搜索结果）填充并校验；推荐模块、分组、公开歌单详情、排行榜、本机歌单与搜索结果的歌曲行通过 `qq_feed::Albums` 加载真实专辑封面（38 圆角 6，`home::row_cover`），`album_mid` 为空或校验失败时保留按序号取色的音符占位块。
- 文档：`DESIGN.md` 补充 QQ 歌曲行封面与「采样与生成纹理的 CPU 副本」条目；`docs/qqmusic.md` 说明逐字升级延后到下一行；`README.md`、`docs/build.md`、`docs/platforms.md`、`docs/qm-api-notices.md`、`docs/qq-access.md` 更新到 0.9.2 与 miuix 2fee7ce。

## 检查

- `cargo fmt --check` 通过。
- `cargo test --offline`：共享核心 `luma-core` 132 项通过；桌面应用 596 项通过，18 项默认跳过；新增 dock 采样失败恢复、symbol mask/glass 缓存驱逐重用、逐字发光首字与词内释放、逐字升级延后等测试。
- `vendor/miuix` 自身 2590 项测试与集成/文档测试通过（使用本机 Cargo 缓存核对）。
- `python -B tools/notices.py`：361 crates、254 段文本、42 条共享引用，与发布构建生成的 `THIRD_PARTY_NOTICES.txt` 一致。

## 实机复测

| 项目 | 结果 |
| --- | --- |
| 滚动后 dock 玻璃 | `checks/dock_scroll_repro.py`（dist 构建，1845×1185）：曲库滚到底再滚回顶部后，`checks/dockscroll/s5-up-dock.png` 与 `s6-later-dock.png` 的 dock 仍模糊折射背后列表（`All We Know` 等）且两帧一致；修复前同一脚本滚回顶部即变为清晰的平涂 fallback |
| 逐字发光 | 隔离夹具（`checks/lyricglow`：18 秒 WAV + 4 行 QRC 逐字歌词，首词起点早于行起点 0.5 秒）逐帧截图 `checks/lyricglow-shots/montage-line1-new.png` 与 `zoom2-0007/0009/0011.png`：首行从约 2 秒起按 暖→风→吹→过→山→谷 单调点亮，每个音节在唱歌时带柔光光晕，行结束前淡出，无回退到前字、无重复闪亮 |
| QQ 歌曲行封面 | `checks/qq-covers3-feed.png`：QQ 音乐推荐页「为你推荐」歌曲行显示真实专辑封面（圆角 38 方块，与统一行布局对齐）；搜索结果、公开歌单详情、本机歌单经同一 `Albums` 管线由单元测试覆盖 |
| 其它回归 | `cargo check --offline --all-targets` 无错误；测试夹具与发布检查脚本未进入发布包 |

## 未验证

- 在线播放 QQ 曲目时「本地逐行 → QQ 逐字」升级延后到下一行的时序由单元测试覆盖（`word_upgrade_waits_for_the_next_line_instead_of_rewinding_the_sung_prefix`），未用真实在线曲目逐首试听确认首句观感。
- 未逐一验证全部音质档位与 DTS:X 多声道；DTS、AC-4、E-AC-3 播放依赖外置解码组件。
- 桌面歌词与安装程序只在本机 Windows x64 上复测，未在其他分辨率、多显示器与不同 DPI 组合下逐一验证。
- 安装程序与卸载程序未签名，Windows SmartScreen 会提示；首次运行需用户确认。
- 未运行 Clippy（当前工具链未安装 `cargo-clippy`）。
