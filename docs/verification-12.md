# Luma Music 0.10.0 验证记录

2027 年 1 月 2 日，Windows x64，Rust 1.100.0，[miuix-rs 2fee7ce](https://github.com/L1angYun/miuix-rs/tree/2fee7ce0b9ca8f0dbf605754ac9cd523d12eea10)，[qm-api-rs 0245f09](https://github.com/YAQMC/qm-api-rs/tree/0245f09606b559005835724e3af0a83b0afe5cb1)。自研解码器的规范依据、数值表来源与未实现项见[解码器设计文档](decoders.md)。

## 改动

- 自研纯 Rust 解码器（新工作区 crate `crates/luma-codec`，`GPL-3.0-only`，零新增第三方运行时依赖）：ISO BMFF 解封装与 `luma-probe` 探针；AC-4 基带解码至 5.1（多帧率、5_X 元素、LFE、SAP 下混、A-CPL、重采样）；DTS Core（XCh、XXCh、X96、XBR、LFE 插值、裸流/DTS-WAV/MP4）；DTS-HD MA / XLL（定点 Core 残差、1–3 声道集、Band 0/1 至 192 kHz、可伸缩位深、跨包延迟）；DTS-UHD Profile 2 声道式 5.1（FTOC、ACE 预测与分配模型 0–5、长短变换、LTS、LFE 插值）。解码器输出 `f32` PCM，数值表与结构参考 MIT 许可的 oxideav-ac4 0.0.11（声明见 `THIRD_PARTY_NOTICES.txt`）及 ETSI TS 103 190-1/-2、TS 102 114、TS 103 491。
- 播放接线（`src/audio.rs`、`src/library.rs`、`src/playlist.rs`、`src/provider.rs`、`src/qq_stream.rs`、`src/qq_phone_stream.rs`）：`MediaDecoder` 在 Rodio 前先尝试 `PcmStream`，支持本地文件、渐进下载与 5.1 多声道直通或立体声下混；`.dts`、`.mp4` 可入库扫描。QQ 音乐 `4000`（杜比全景声，IMS 立体声）与 `3000`（DTS:X，5.1 下混）直接进入自研解码，不再前置降级；`4100`/`4200`/`4300` 仍保留降级。
- XLL 尾部兼容（`crates/luma-codec/src/dts/xll/frame.rs`）：按 FFmpeg `dca_xll.c` 的处理，允许 2 字节 trailer 与最多 3 字节非零 dword 对齐填充，超过 5 字节才报 `UnsupportedFeature`；此前真实 DTS-HD MA 流因尾部非零填充被误拒。
- DTS-UHD 其余路径：分配模型 3、5 按 TS 103 491 表 9-52/9-63..9-69 实现；22 带模式（`bandwidth_mode=3`）仅对缺少掩蔽斜率的模型 0/2/3 拒绝，模型 1/4/5 放开；`dtsy`（Profile 3）与未定义 Profile 在解码前给出明确错误；44.1 kHz 与非 1024 点帧长分别报错；高分辨 VQ 补阈值与分裂深度边界单测。
- QQ 音乐高品质档人声轨修复（`src/qq_phone_stream.rs`）：删除 `OGG 640` 对 `vs[9]`（QQ 的纯人声/伴奏 `O801` 轨）的媒体 MID 映射与可用性推断，改回使用歌曲的发行媒体 MID；此前降级到 640 kbps 时可能播放纯人声轨。
- 前端性能与动效（`src/lyric_layer.rs`、`src/lyric_overlay.rs`、`src/karaoke.rs`、`src/app.rs`、`src/design.rs` 等）：桌面歌词改为 `map_async` 异步读回并按 `design::OVERLAY_FRAME_MS`（33 ms）节拍提交，静止且指针不动时不再重绘；歌词行 galley 跨帧缓存（96 行，`atlas` 或宽度变化时失效）；最小化时跳过整棵界面重建；新增单行标签 galley 缓存；QQ 歌曲行仅对可见区请求封面与布局。逐字发光的 `EMPHASIS_FLOOR`、缩放、释放等视觉参数未改。
- 文档与许可：`README.md`、`docs/build.md`、`docs/platforms.md`、`docs/qm-api-notices.md`、`docs/qq-access.md`、`docs/qqmusic.md`、`docs/decoders.md` 同步到 0.10.0；`tools/notices.py` 登记 `luma-codec` 与 oxideav-ac4、ETSI 声明；`tools/package.py` 与 `tools/test_release_boundary.py` 加入解码器源码白名单、AC-4 许可校验与 `docs/verification-12.md`。

## 检查

- `cargo fmt --all -- --check` 通过；`cargo check --offline --all-targets` 通过。
- `cargo test --offline`：`luma-codec` 库 307 项通过、1 项跳过；集成测试 `dts_core_local` 2 项、`uhd_profile` 4 项通过，其余 8 项本地向量与长样本测试默认跳过；`luma-core` 132 项通过；桌面应用 609 项通过、21 项默认跳过。合计 1054 项通过、30 项跳过、0 失败。
- `python -B tools/test_release_boundary.py` 10 项全部通过；`python -B tools/notices.py` 输出 361 crates、254 段许可文本、42 条共享引用，发布包 `THIRD_PARTY_NOTICES.txt` 与之逐字节一致。
- 本机唤醒的 `#[ignore]` 音频链路测试（`cargo test --offline --bin luma-music audio::tests:: -- --ignored --nocapture`，静音输出设备，向量 `checks/tmp/shinian-4000.bin` 与 `checks/tmp/dtsx-plain.bin`）：`ac4_file_and_progressive_replacement`、`dts_file_and_progressive_replacement`、`dts_core_file_and_progressive_replacement`、`muted_output_device_round_trip` 全部通过，含本地文件起播、渐进流替换、定位与末尾读取。

## 向量与实机复测

| 项目 | 结果 |
| --- | --- |
| AC-4 真实广播与流媒体样本 | `checks/tmp/vectors/ac4/`：`KDAF.ts` 900 帧（1,441,440 样本）、`WJCT.ts` 869 帧（1,391,790 样本）、`atsc3-aspx-num-env.ts` 1,349 帧（每声道 2,160,559 样本）6,238 个音频包全部解码，5.1 下混 RMSE 0.0607 / 0.0189 / 0.0198；`believer.mp4` 4,805 帧 9,840,640 样本。A-SPX 频段（19–20 kHz）功率提升 +18.76 / +43.88 / +44.93 dB。 |
| AC-4 QQ `4000` 向量 | `checks/tmp/shinian-4000.bin`（6,600,424 字节，fast-start MP4）：4,815 帧 / 205.440 秒 / 48 kHz 双声道，RMS 0.06740594（−23.43 dBFS）、峰值 0.40505171、静音帧 80；57 个定位点最大误差 9e-8。改前后 39,403,520 个 `f32` 值逐字节一致。 |
| DTS Core 合成向量 | 24 个输入、4,918 个访问单元、16,740,352 个声道采样值与 FFmpeg `dca` 对照：5.1 Core RMS 误差 −165.916 / −101.361 dBFS，最差（4.0 PR）−96.165 dBFS，目标 ≤ −72 dBFS；X96 47–48 kHz 功率一致；XCH/XXCH/XBR/LFE 与裸流、DTS-WAV、`dtsc`/`dtsh`/`dtsl` 路径通过。 |
| DTS-HD MA / XLL | 合成向量 15 组与 32 组合计 2,568,192 个声道采样值与本机 FFmpeg 逐样本一致（最大误差 0 LSB）。公开 DTS-HD MA 4 个样本（5.1/24/48、5.1/16/48、5.0/24/96、7.1/24/48）合计 6,935,552 帧、41,703,424 个声道采样值逐样本 0 LSB；`LUMA_DTS_XLL_DIR=checks/tmp/vectors/dts-public/run cargo test --offline -p luma-codec --test xll_local -- --ignored --nocapture` 通过。 |
| DTS-UHD QQ `3000` 向量 | `checks/tmp/dtsx-plain.bin`（6,249,726 字节，`dtsx` + `udts` Profile 2，5.1）：10,398 / 10,398 帧、221.824 秒、48 kHz 双声道，RMS 0.14577320（−16.73 dBFS）、峰值 0.68607408（−3.27 dBFS）、静音帧 53；75 个定位点最大绝对误差 0；release 构建整曲解码 1.188 秒；与独立参考对齐 1312 采样的六声道相关 0.99915–0.99983。 |
| 前端帧时与歌词基准 | `checks/frame-probe.log` 59 个样本：首帧 3.70 / 最大 336.25 ms 为冷启动；其余 58 帧平均帧时 1.07 ms、单帧最大均值 1.96 ms，最大单次 51.89 ms。无头 karaoke 基准（release 180 帧）两行 verse 平均 0.058 → 0.044 ms（p95 0.092 → 0.075）。标签排版微基准 60 标签中位数 63.5 → 9.5 μs；48 行标题布局 48 → 3 次。 |
| QQ 高品质人声轨 | 新增 `ogg640_uses_the_release_media_mid_instead_of_the_vocal_track` 与 3000/4000 选档回归测试通过；`4000`、`3000` 在候选表中优先于降级档，640 kbps 不再指向 `vs[9]`。 |

## 未验证

- AC-4 的 A-CPL 仅经合成向量验证；A-JOC 对象重建、SSF、7.x、22.2 声道、HRTF 双耳渲染未实现，遇到时返回明确错误。未用 A-JOC 真实曲目在线播放。
- DTS-UHD Profile 3（`dtsy`）、44.1 kHz、对象渲染与双耳输出未实现；分配模型 3/5、22 带模式、高分辨 VQ 仅有合成或边界单测，没有真实样本；本地样本只有 5.1 声道式 Profile 2。
- DTS-HD MA 只验证了上述 4 个公开立体声/多声道样本与本机合成向量；蓝光 DTS:X 对象扩展、替换集、四频带 384 kHz 与 LFE=1 定点路径未实现或未验证。
- 本次未用真实 QQ 音乐账号做在线取链与逐首试听：`4000`/`3000` 使用本地保存的 QQ 向量走完整播放链路（含渐进替换与静音设备输出），QQ 640 kbps 人声轨修复由代码与单元测试验证，未逐首听感确认。
- 未做真实声卡扬声器试听；音频链路测试使用静音输出设备，主观听感与音量平衡未评估。
- 桌面歌词异步读回与最小化跳过重建未在真实 GPU/多显示器/不同 DPI 下逐一验证；滚动时玻璃的偶发尖峰未能复现，本轮未改。
- 安装程序与卸载程序只在本机 Windows x64 上验证，未签名，Windows SmartScreen 会提示；未运行 Clippy（当前工具链未安装 `cargo-clippy`）。

## 0.11.0 更正

- 0.10.0 把「QQ 640 kbps OGG 只有人声」归因于 `OGG 640` 误用了 `vs[9]`（纯人声/伴奏轨），并因此删除了该映射；这是误判。QQ 音乐 21.0.7.8 的 `SongInfo.k5()` 确实从 `vs[9]` 取得 640 的媒体 MID；真正原因是该 OGG 为四声道文件（两对立体声混音），Rodio 下混到立体声时丢弃了后两个声道。0.11.0 恢复 `640 → vs[9]`，在 `src/audio.rs` 合并两对立体声，详见 [verification-13.md](verification-13.md)。
