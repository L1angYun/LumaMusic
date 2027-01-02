# Luma Music 0.11.3 验证记录

2027 年 1 月 2 日，Windows x64，Rust 1.100.0，[miuix-rs 2fee7ce](https://github.com/L1angYun/miuix-rs/tree/2fee7ce0b9ca8f0dbf605754ac9cd523d12eea10)，[qm-api-rs 0245f09](https://github.com/YAQMC/qm-api-rs/tree/0245f09606b559005835724e3af0a83b0afe5cb1)。0.11.1 的连续过渡见[上一期记录](verification-14.md)，0.11.2 的严格单调基线见[上一期记录](verification-15.md)。

## 改动

- 背景：0.11.2 为避免 0.11.1 的“突然放大”和进度回退，删除了播放期逐词放大、整行缩放、上浮与大部分扫光层次，扫光变成平坦推进。用户反馈“为什么要删掉，扫光全变单调，我只是要柔和一点”。0.11.3 重新引入轻微的逐词/整句放大、柔和上浮与四层扫光/光晕，同时保留 0.11.2 的单调进度。
- 沉浸歌词几何与节奏（`src/karaoke.rs`、`DESIGN.md`）：逐词使用 `WORD_SWELL_SCALE = 0.030` 的 +3% 慢速呼吸，`word_envelope_params` 以 0.28–0.40 秒起势、0.30–0.42 秒回落，长词按 `reach = max(height * 0.058, 1.3)` 限幅；词尾以 `WORD_AFTERGLOW_CARRY = 0.35` 接力、在 `WORD_AFTERGLOW_DURATION = 0.28` 秒内收束，避免词交接亮度谷值。整句以 `LINE_FOCUS_SCALE = 0.008` 的 +0.8% 轻聚，`tau` 0.22/0.28 秒；上浮 `WORD_FLOAT_RATIO = 0.014`，上限 `WORD_FLOAT_MAX_PT = 0.62pt`（约 150% DPI 下 0.93 px），翻译行不移动。相关曲线使用 C² `smootherstep`。
- 扫光与光晕（`src/karaoke.rs`）：未唱基线 `UNLIT_FLOOR = 0.50`；宽柔边 `SWEEP_SOFTNESS_BASE = 1.48` 随呼吸增加最多 0.34；活跃亮核为 1.00；单 `Mesh` 16-tap 双环光晕 `SUNG_HALO_INNER = 0.048`、`SUNG_HALO_OUTER = 0.021`，已唱前缀保留 34% 稳定微光；已唱稳定白 `SUNG_SETTLED_LEVEL = 0.90`。`glyph_lit` 仍在缩放前用未变形 quad 坐标计算，`u=0` 恒 0、`u=1` 恒 1；暂停时的 `pause_dim = 0.92` 只做整行均匀轻压暗，`softness`、`core_boost` 不再依赖 `play_mix`，扫光边界不因暂停或恢复移动。
- 保留 0.11.1/0.11.2 的换曲残影、远距跳转错峰入场、近距滑行、歌词↔队列交叉溶解、场景切换、`mono_position` 对小于 25 ms 音频时钟微抖动的吸收、进句不双重压暗和减弱动态降级（减弱动态下缩放 1.0、上浮 0、光晕 0）。
- 测试（`src/karaoke.rs`）：更新并补充回归测试，断言逐词峰值缩放落在 1.020–1.038 且单帧变化小于 0.4%、整句聚焦比例 1.005–1.012 且单帧变化小于 0.2%、上浮 0.20–0.67pt 且译文行不动、10 ms 步进光感与进度前沿无回退、词交接连续性小于 0.015，并保留暂停/恢复、进句防双重压暗、时钟微抖动与 `Departing` 残影测试。
- 发布输入：`Cargo.toml`、`crates/luma-installer/Cargo.toml`、`crates/luma-installer/uninstaller/Cargo.toml` 与 `Cargo.lock` 升到 0.11.3；`tools/package.py`、`tools/test_release_boundary.py` 收录 `docs/verification-16.md`；`README.md`、`docs/build.md`、`docs/platforms.md`、`docs/qm-api-notices.md`、`docs/qq-access.md` 同步版本与说明。

## 检查

- `cargo fmt --all -- --check`、`cargo check --offline --all-targets` 通过，`luma-music` 0 warning。
- `cargo test --offline --workspace`：桌面应用 627 项通过、22 项跳过；`luma-core` 132 项通过；`luma-codec` 313 项通过、9 项跳过；合计 1072 项通过、31 项跳过、0 失败。测试数量与 0.11.2 持平，新增/改写的是逐词与整句柔和动效的断言。
- `python -B tools/test_release_boundary.py` 10 项全部通过；`python -B tools/notices.py` 生成 361 个 crates、254 份不同许可文本、42 处共享引用，与发布包 `THIRD_PARTY_NOTICES.txt` 一致。
- 发布包在 `checks/release-0.11.3` 离线生成；安装器端到端测试（`checks/installer-test/e2e.ps1`，47 项）覆盖静默安装与 LumaData 迁移、就地升级、文件占用回滚、卸载保留数据、重装与彻底卸载，全部通过。测试前备份并临时移除本机既有 0.11.1 的开始菜单/桌面快捷方式与卸载注册表项，测试后恢复并核对哈希，未改动用户安装目录与 LumaData。
- 真实窗口 60fps 逐帧对比（隔离沙盒，Release 构建，1845×1185 D3D12 @ 150% DPI，本地 WAV 与 TTML 时间轴）：Before 为 0.11.2，After 为 0.11.3，观测短音节、1.35 秒长音、英文空格词、直接交接、180 ms 停顿、同时间戳、换行、词中暂停恢复、滚轮浏览、歌词↔队列、近距滑行、进度条 seek 与换曲。逐张查看 `checks/tmp/agy-soft-shots/after` 的 6 组 filmstrip：放大与上浮可见但不突兀，扫光保持层次，暂停/恢复与词交接未见回退。基准脚本、截图与 `metrics.json` 位于 `checks/tmp/agy-soft-*`，收尾时清理。
- 速度限制：极快语速（每字 < 180 ms）因起势被拉长到 0.28 秒以上，峰值停在约 +0.5%–+1.0%，主要依靠亮核、宽柔边与光晕呈现节奏，不追求短促抖动的放大。

## 实测数据

| 真实窗口观测（Line 0 全句） | 0.11.1 | 0.11.2 | 0.11.3 | 说明 |
| --- | ---: | ---: | ---: | --- |
| 整行宽度 `bbox_w`（min..max） | 544..561 px | 548..548 px | 548..553 px | 0.11.3 为 +5 px（+0.91%），落在 +0.5%–+1.0% 轻聚区间；单帧最大 +1 px |
| 逐词缩放峰值 | 1.070× | 1.000× | 1.030× | 0.11.3 单字单帧变化小于 0.25% |
| 整句聚焦峰值 | +3.0% | 0 | +0.8% | 左中锚定，不挤邻 |
| 上浮 | 上沿跳约 6 px | 0 | ≤ 0.62 pt / 约 0.93 px | 整字平移，无斜切，译文行不动 |
| 完整字形高度 | 受放大与上跳影响 | 50 → 51 px | 50 → 54 px | 含 +3% 呼吸、微浮与光晕抗锯齿边缘 |
| 词交接/180 ms 停顿前沿回退 | 7 次 / 29 px | 0 次 / 0 px | 0 次 / 0 px | 已唱前缀恒亮，无暗缝 |
| 活跃亮核 → 已唱稳定白（`落`） | 词尾归零闪烁 | 208.81 → 206.09 | 208.59 → 189.97 | 恢复约 18.6 luma 的柔和层次 |
| 字顶外光晕采样 | 词尾归零 | 12.9 → 20.0 | 27.2–29.6 → 15.7 | 活跃词更暖，已唱保留稳定微光 |
| 进句未唱字亮度 | 128.04 → 99.72 → 123.28 | 120.73 → 120.92 | 112.95 → 113.42 | 未重新出现双重压暗 |

| 词中暂停 → 恢复 | 0.11.1 | 0.11.2 | 0.11.3 |
| --- | ---: | ---: | ---: |
| 整行宽度 `bbox_w` | 269..273 px | 263..263 px | 265..265 px |
| 排光前沿回退 | 9 次 / 161 px | 0 次 / 0 px | 0 次 / 0 px |
| 亮度变化 | 恢复 50 次降亮，最大 −39.25 luma | 整行轻压暗后恢复 | 整行约 6–8% 轻压暗（已唱约 208 → 195，未唱约 128 → 118），恢复后继续向前推进 |

- 说明：暂停时 `pause_dim = 0.92` 会让以绝对亮度 138 为阈值的取样等高线在宽柔边上平移约 9 px；这是整行均匀压暗造成的取样平移，不是逐字进度边界回退。归一化字形边界、单元测试与逐张 filmstrip 均验证边界不变。
- 稳态快照耗时（`--snapshot`，60Hz / 120Hz / 减弱动态）：0.11.2 为 219 / 217 / 129 ms，0.11.3 为 224 / 222 / 127 ms；无白闪、无空白帧，最大单帧亮度步进 0.0091。差异约 2%，仍低于 0.11.1 的 258 / 260 / 152 ms。

## 未验证

- 在线 QQ 音乐流媒体歌词的弱网晚到 QRC/TTML 时序未连网长测；本轮使用本地 WAV 与 TTML 时间轴覆盖关键歌词事件。
- 240Hz 物理显示器主观观感、多显示器、其它 GPU/DPI 比例与上百字不断行的极端逐字段落未做人工长测；当前实录为 1845×1185 的 D3D12 窗口。
- 安装程序与卸载程序只在本机 Windows x64 验证，未签名，Windows SmartScreen 会提示；未运行 Clippy（当前工具链未安装 `cargo-clippy`）。
