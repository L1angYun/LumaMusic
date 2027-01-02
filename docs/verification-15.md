# Luma Music 0.11.2 验证记录

2027 年 1 月 2 日，Windows x64，Rust 1.100.0，[miuix-rs 2fee7ce](https://github.com/L1angYun/miuix-rs/tree/2fee7ce0b9ca8f0dbf605754ac9cd523d12eea10)，[qm-api-rs 0245f09](https://github.com/YAQMC/qm-api-rs/tree/0245f09606b559005835724e3af0a83b0afe5cb1)。0.11.1 的沉浸歌词连续过渡见[上期记录](verification-14.md)。

## 改动

- 沉浸歌词的播放期几何（`src/karaoke.rs`、`DESIGN.md`）：删除逐词 `EMPHASIS_SCALE = 0.07` 的 +7% 字形放大、当前句 `row_scale` 的 +3% 行框缩放、`LineStyle.scale` 和逐字 `dy` 上跳。播放中所有字形与行框保持 1.0 倍，不再在约 0.1 秒内突然放大。
- 逐字进度（`src/karaoke.rs`）：用严格单调的字内柔边扫光 `glyph_lit`（`SWEEP_SOFTNESS = 1.25`）替换依赖 `sweeping`/`play_mix` 的布尔切换；用只覆盖已唱前缀、词交接与停顿不回零的 `sung_halo` 替换 `emphasis_halo`；对齐 `UNLIT_FLOOR = 0.54` 与 `synced_base`，消除进句的双重压暗；暂停仅对当前句施加整体平稳的 `pause_dim = lerp(0.92..=1.0, play_mix)`，未唱底亮不再反向抬升；连续播放用 `mono_position` 吸收小于 25 ms 的时钟微抖动，seek、拖动、换曲与时间校准立即重置。
- 保留 0.11.1 的换曲残影、远距跳转错峰入场、近距滑行、歌词与队列交叉溶解、场景切换和减弱动态降级；这些过渡不改变播放时的字号与进度单调性。
- 测试（`src/karaoke.rs`）：更新原先把放大、词尾归零或上跳当成预期的 5 个旧单测，新增零缩放、10 ms 步进严格单调、词中暂停恢复、进句防双重压暗、时钟微抖动与 `Departing` 残影无光标/光晕的回归测试。
- 发布输入：`Cargo.toml`、`crates/luma-installer/Cargo.toml`、`crates/luma-installer/uninstaller/Cargo.toml` 与 `Cargo.lock` 升到 0.11.2；`tools/package.py`、`tools/test_release_boundary.py` 收录 `docs/verification-15.md`；`README.md`、`docs/build.md`、`docs/platforms.md`、`docs/qm-api-notices.md`、`docs/qq-access.md` 同步版本与说明。

## 检查

- `cargo fmt --all -- --check`、`cargo check --offline --all-targets` 通过，`luma-music` 0 warning。
- `cargo test --offline --workspace`：桌面应用 627 项通过、22 项跳过；`luma-core` 132 项通过；`luma-codec` 313 项通过、9 项跳过；合计 1072 项通过、31 项跳过、0 失败。较 0.11.1 净增 3 项回归测试。
- `python -B tools/test_release_boundary.py` 10 项全部通过；`python -B tools/notices.py` 生成 361 个 crates、254 份不同许可文本、42 处共享引用，与发布包 `THIRD_PARTY_NOTICES.txt` 一致。
- 发布包在 `checks/release-0.11.2` 离线生成；安装器端到端测试（`checks/installer-test/e2e.ps1`，47 项）覆盖静默安装与 LumaData 迁移、就地升级、文件占用回滚、卸载保留数据、重装与彻底卸载，全部通过。测试前备份并临时移除本机既有 0.11.1 的开始菜单/桌面快捷方式与卸载注册表项，测试后恢复并核对哈希，未改动用户安装目录与 LumaData。
- 真窗口 60fps 逐帧对比（隔离沙盒，Release 构建，1845×1185 D3D12，本地 WAV 与 TTML 时间轴）：`checks/tmp/agy-word-shots/{before,after}` 的 6 组连拍逐张目检，`metrics.json` 记录原始帧。修复后播放期无字号/行框缩放、无词交接与长音亮度回退；暂停/恢复时整行同步保留已唱/未唱对比，恢复单调提亮。基准脚本与截图位于 `checks/tmp/agy-word-*`，收尾时清理。

## 实测数据

| 真实窗口观测（Line 0 全句） | 0.11.1 | 0.11.2 | 结论 |
| --- | ---: | ---: | --- |
| 整行宽度 `bbox_w`（min..max） | 544 .. 561 px | 543 .. 544 px | 宽度增长从 3.12% 降到 0.18%，仅抗锯齿差异 |
| 字形上沿 `bbox_ymin` | 97 .. 103 px | 103 .. 103 px | 上跳从 6 px 降到 0 |
| 基准带高度 `bbox_h` | 23 .. 29 px | 23 .. 23 px | 不再撑大行框 |
| 完整字高（词前 vs 词中） | 受缩放与上跳影响 | 50 px → 50 px | 0 px 尺寸变化 |
| 词交接/180 ms 停顿前沿回退 | 7 次，最大 29 px | 0 次 / 0 px | 已唱前缀恒亮，无暗缝 |
| 进句未唱字亮度 | 128.04 → 99.72 → 123.28（−28.32 luma） | 120.65 → 120.78 → 120.85 → 120.91 | 不再进句闪暗 |

| 词中暂停 → 恢复（Line 2） | 0.11.1 | 0.11.2 | 结论 |
| --- | ---: | ---: | --- |
| 未裁剪整行前沿回退 / 最大距离 | 9 次 / 161 px | 0 次 / 0 px | 暂停不吞边界，恢复不回缩 |
| 已唱区亮度 | 暂停时未唱字异常拉亮；恢复 50 次降亮，最大 −39.25 luma | 播放约 220.7，暂停整体轻暗至约 209.7（对比保留），恢复至约 221.4 | 暂停为整行同步约 8% 轻压暗，不改变进度边界 |
| 整行宽度 `bbox_w` | 269 .. 273 px | 282 .. 282 px | 0 px 缩放 |

- 稳态快照耗时（`--snapshot`，60Hz / 120Hz / 减弱动态）：0.11.1 为 258 / 260 / 152 ms，0.11.2 为 236 / 232 / 131 ms；无白闪或空白帧。移除缩放、逐字 `pivot`/`mask` 分配与 `dy` 后，非逐字行回到零拷贝 `TextShape` 快路径，可见逐字行只做单趟顶点着色与单个已唱前缀光晕 Mesh。

## 未验证

- 在线 QQ 音乐弱网晚到 TTML/QRC 的真实时序未连网长测；本次用本地 WAV 与 TTML 时间轴覆盖词交接、180 ms 停顿、同时间戳、换行、词中暂停与恢复以及滚轮浏览。
- 多显示器、其它 GPU/DPI 比例、60/120Hz 以外刷新率与上百字不断行的极端逐字段落未做人工长测；已覆盖 1845×1185 的 D3D12 窗口与减弱动态。
- 安装程序与卸载程序只在本机 Windows x64 验证，未签名，Windows SmartScreen 会提示；未运行 Clippy（当前工具链未安装 `cargo-clippy`）。
