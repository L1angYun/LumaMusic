# Luma 自研音频解码器设计文档（AC-4 / DTS 家族）

> **状态**　M0 容器探针、M1 播放接线已完成。M2/M3 已支持多帧率 AC-4 声道式呈现至 5.1，含 QQ `4000` 的 IMS 立体声和 5.1 下混。A-CPL 仅经合成验证。M6 已支持 QQ `3000` 对应的 DTS-UHD Profile 2 声道式 5.1 MP4（分配模型 0–5，模型 3/5 与 22 带仅经合成向量验证），默认下混立体声；`dtsy` 与其他 DTS-UHD Profile 会被识别并明确拒绝；高分辨 VQ 仅有边界单测。M4 已接通 DTS Core、XCh、XXCh、X96 与 XBR，本机合成向量达到误差目标。M5 已支持 DTS-HD MA 的定点 Core 残差、多声道集、双频带至 192 kHz、可伸缩低位与跨包延迟。空间对象渲染尚未实现。实测和复测方法见 §2.2 与 §6。
> **目标版本**：Luma Music 0.9+  
> **核心路线**：纯 Rust 自研解码器（独立工作区 crate `crates/luma-codec`），彻底消除对系统外置解码器 / 外部 `ffmpeg` 进程的依赖，并保持 Luma Music `GPL-3.0-only` 与离线构建体系的一致性。

---

## 目录

1. [现状与阻塞点](#1-现状与阻塞点)
2. [目标、范围与实测样本研判](#2-目标范围与实测样本研判)
3. [容器与码流结构逐层拆解](#3-容器与码流结构逐层拆解)
4. [Crate 设计：`crates/luma-codec`](#4-crate-设计cratesluma-codec)
5. [与 Luma 音频管线的集成方案](#5-与-luma-音频管线的集成方案)
6. [分阶段里程碑与测试矩阵](#6-分阶段里程碑与测试矩阵)
7. [开源实现调研、许可证合规与红线](#7-开源实现调研许可证合规与红线)
8. [风险、架构取舍与未决问题](#8-风险架构取舍与未决问题)
9. [参考规范与公开链接](#9-参考规范与公开链接)

---

## 1. 现状与阻塞点

### 1.1 当前解码栈与已支持格式

Luma Music 当前在 [`Cargo.toml`](../Cargo.toml) 第 21 行引入 `rodio = { version = "0.21.1", features = ["symphonia-all"] }`，由 `Cargo.lock` 锁定至 `symphonia 0.5.5` 全套子 crate：

| 层次 | 实际引入的 crate（`Cargo.lock`） | 当前覆盖范围 |
| :--- | :--- | :--- |
| 输出与混音 | `rodio 0.21.1`、`cpal 0.16.0` | WASAPI 输出设备枚举、混音、重采样 |
| 容器解封装 | `symphonia-format-isomp4`、`symphonia-format-ogg`、`symphonia-format-riff`、`symphonia-format-mkv`、`symphonia-format-caf` | MP4/M4A、Ogg、WAV/AIFF、MKV/WebM、CAF |
| 音频解码 | `symphonia-bundle-flac`、`symphonia-bundle-mp3`、`symphonia-codec-aac`、`symphonia-codec-alac`、`symphonia-codec-vorbis`、`symphonia-codec-pcm`、`symphonia-codec-adpcm` | FLAC、MP1/MP2/MP3、AAC-LC、ALAC、Vorbis、LPCM、ADPCM |
| 外部转码兜底 | [`src/transcode.rs`](../src/transcode.rs) | **仅限本地**非加密 MP4 中的 `ac-3`/`ec-3`，调用 PATH 中的 `ffprobe`/`ffmpeg` 转为 48 kHz 立体声 16-bit WAV（上限 256 MiB） |

[luma-codec](../crates/luma-codec/src/lib.rs) 在 Rodio 前处理 AC-4 单声道至 5.1 和 DTS-UHD Profile 2 声道式 5.1 MP4。还可播放裸流 `.dts`、RIFF/WAVE 内嵌 DTS 和 MP4 的 `dtsc`、`dtsh`、`dtsl`。实际解码层由首个访问单元确定。有 XLL 的轨道按 §3.3.3 解码，遇到不支持的 MA 配置会明确报错。无 XLL 时可播放兼容 Core 及有损扩展。`dtse`（LBR）、DTS-UHD Profile 3（`dtsy`）与其他未实现配置仍会明确报错。在线 AC-3/E-AC-3 和 QQ AICodec（`nac`）尚无内置解码器。

### 1.2 QQ 在线 MP4 的处理路径

1. [候选档位](../src/qq_phone_stream.rs)中，`Quality::Dts` 直接选择 `3000`（`DT03` / `DTM3`，`vs[30]`）。`Quality::Dolby` 优先考虑 `4000`（`D008` / `D0M8`，`vs[35]`）。两者均无前置降级，`4100/4200/4300` 仍先尝试 `5500/4500/700`。
2. [QQ 传输层](../src/qq_stream.rs)识别 MP4 后以 `m4a` 提示发布。两处 QQ 短体检查和 [OpenSubsonic](../src/provider.rs) 共用 `audio::probe_complete_stream`，通过配置和帧头区分可识别的 AC-4/DTS 与损坏的音频。播放前另行检查配置是否支持。
3. [音频引擎](../src/audio.rs)对相关流先调用 `PcmStream`。普通 AAC/ALAC 等返回 `UnsupportedFormat`，从零位置交给 Rodio。在 AC-4、DTS Core、DTS-HD 和 DTS-UHD 的支持范围内直接解码为 PCM，无需外部转码器。受保护的文件、已知但未实现的编码、解码或传输错误分别上报。
4. `5000` 在 `spec()` 中对应 `Q001.flac` / `Q0M1.mflac`、`vs[4]`，维持 5.1 FLAC 的原有选择策略。此次没有调整 QQ 档位。
5. 本地文件按内容分派。只有普通格式回退才可能进入原有的 AC-3/E-AC-3 转码路径。详见 §5.2–5.4。

### 1.3 当前 PCM 输出格式与下游契约

`src/audio.rs` 对任何解码器的输出契约极其清晰，完全不耦合特定编解码器：

- **样本类型**：`Iterator<Item = f32>`，归一化浮点范围 `[-1.0, 1.0]`，多声道采用**交错排列（interleaved）**（如立体声 `[L0, R0, L1, R1, ...]`，5.1 为 `[FL, FR, FC, LFE, SL, SR, ...]`）。
- **元信息与校验**：`audio_format(decoder: &impl Source)`（[`src/audio.rs`](../src/audio.rs) L985–L992）读取 `sample_rate()` 与 `channels()`，要求 `rate ∈ [1_000, 768_000]`、`channels ∈ [1, 32]`；`total_duration()` 用于 [`reached_end()`](../src/audio.rs)（L975–L983）写入总时长；`try_seek(Duration)` 用于 [`prepare_stream()`](../src/audio.rs)（L894）与 [`stream_track()`](../src/audio.rs)（L1052）。
- **下游消费**：
  - [`Buffer`](../src/audio.rs)（L1168–L1242）按起播时锁定的 `(rate, channels)` 分配最多 200 ms（且不超过 `1_048_576 / channels` 帧）的原子无锁环形缓冲；
  - [`Render`](../src/audio.rs)（L1245–L1329）实现 `rodio::Source`，在音频回调中读取 `Buffer`、应用平滑音量并裁剪至 `[-1.0, 1.0]`，同时将每帧全声道均值写入 `Buffer.mono`；
  - [`Analyzer`](../src/audio.rs)（L1331–L1429）从 `Buffer.mono` 读取 4096 点做 Hann 窗 FFT（`rustfft`），驱动 10 种可视化场景的频谱与节拍。
  - **关键限制**：`Buffer` 在单次 `Playback` 会话内**不支持中途动态变更 `rate` 或 `channels`**，因此自研解码器输出层必须在整个曲目会话内维持稳定的 `(rate, channels)`。

---

## 2. 目标、范围与实测样本研判

### 2.1 总体目标

1. **零外置依赖**：纯 Rust 实现 MP4 专用解封装与 AC-4 / DTS 家族解码，不依赖系统 MFT、不调用外部 `ffmpeg`/`ffprobe`、不内嵌 C 动态库或静态库。
2. **完整兼容现有流式与离线体系**：支持本地文件与 `luma_core::progressive::Reader` 渐进边下边播、精确 seek、中途切换音质验证（`verify_replacement_native`）、`LumaMusic` 离线 Cargo 编译与多端共享。
3. **高鲁棒性与安全边界**：遵循 `luma-core` 传统，默认 `#![forbid(unsafe_code)]`（SIMD 优化作为可选隔离 feature），对畸形/截断码流保证零 panic、零越界、内存有界。

### 2.2 QQ 音乐实测样本的关键研判（开工前必做核验）

[QQ 音质映射](../src/qq_phone_stream.rs)中记录的 `3000` 文件大小与手头的 6,249,726 字节向量相符。判断具体编码时同时检查 `stsd`、配置盒和帧头。本机已确认该向量为 `dtsx` + `udts` 的 DTS-UHD Profile 2，不能用 DTS Core 解码器代替。

#### M0 实测与复测

在项目根目录按 [构建指南](build.md) 设置离线 Cargo 缓存与临时目录。下面的命令只读取本机文件，支持多个路径，按内容识别 MP4、AC-4 和 DTS 裸流。

```powershell
$env:CARGO_HOME = "$PWD\checks\cargo"
$env:CARGO_NET_OFFLINE = "true"
$env:TEMP = "$PWD\checks\tmp"
$env:TMP = $env:TEMP
$env:TMPDIR = $env:TEMP
cargo run --offline -p luma-codec --bin luma-probe -- checks/codec-vectors/local/sample.mp4
cargo test --offline -p luma-codec

# 可选，逐帧核对本机目录内的明文 MP4 样本和同步标记
$env:LUMA_CODEC_VECTORS_DIR = "$PWD\checks\codec-vectors\local"
cargo test --offline -p luma-codec scan_local_vectors -- --ignored --nocapture
```

报告列出每条音轨的 `stsd` 原始标签、配置、前 10 个访问单元和前 3 个单元各至多 32 字节的十六进制前缀。`pts` 和 `duration` 按该轨的 `timescale` 计量。总时长为各包时长之和，尚未应用 `elst` 裁剪。裸流仅预览，不推算全曲时长。逐帧测试用于含准确同步表、包时长与编码一致的本地向量。检查报告含媒体前缀，应留在 `checks/` 下。

| 本机明文样本 | 容器和信令 | 全帧核对 |
| --- | --- | --- |
| 6,600,424 字节 | `mp42`、`ac-4`、`dac4` v1，48 kHz，双声道。v2 具有 [IMS 和 Atmos 信令](https://ott.dolby.com/OnDelKits/AC-4_Online_Delivery_Kit_1.6/Documentation/Dolby_AC4_spec/help_files/topics/c_signaling_ac4_in_iso.html)，v1 提供立体声兼容描述 | 4,815 帧，每帧 2,048 个采样，201 个关键帧，205.440 秒 |
| 6,249,726 字节 | `isom`、`dtsx`、`udts`，DTS-UHD Profile 2，48 kHz，声道掩码 `0x3f`，FTOC 指示完整声道混音 | 10,398 帧，每帧 1,024 个采样，222 个同步帧，221.824 秒 |

另外四个同尺寸 MP4 分别写有 `dtsc`、`dtsh`、`dtsl`、`mp4a`，除这四字节外与表中 DTS 样本完全相同。探针保留各自的标签，用配置盒和实际帧头判定分支。这些副本只算一个独立向量。文件名、大小与档位线索不足以证明来源，仍需带档位记录的 `D008` 和 `DT03` 明文样本复核。

[容器索引](../crates/luma-codec/src/container/mp4.rs)跳过 `mdat` 主体并保留绝对偏移。单个 `moov` 或 `moof` 上限 32 MiB，累计元数据上限 64 MiB，整文件最多 200 万个采样，默认单包上限 4 MiB。[只读探针](../crates/luma-codec/src/probe.rs)与[播放入口](../crates/luma-codec/src/source.rs)共享格式和配置解析，播放时按需读取压缩包。

#### QQ 4000 的 PCM 回归

在仓库根目录运行上面的离线环境设置，再执行以下命令。输入为本机已有的 6,600,424 字节 MP4，WAV 输出必须位于已忽略的 `checks/` 内。常规 `cargo test --offline` 使用纯 Rust 合成 MP4，无需这些文件。

```powershell
$env:LUMA_AC4_INPUT = "$PWD\checks\tmp\shinian-4000.bin"
$env:LUMA_AC4_WAV = "$PWD\checks\tmp\shinian-4000-dec.wav"
cargo test --release --offline -p luma-codec --test ac4_local -- --ignored --nocapture
cargo test --offline -p luma-music ac4_file_and_progressive_replacement -- --ignored --nocapture
```

[全曲检查](../crates/luma-codec/tests/ac4_local.rs)逐包核对 PTS、长度、有限值、幅度及接缝，导出未额外调节响度的 32 位浮点 WAV，并将 57 个定位点与顺序解码对照。一次本机 release 运行共 4,815 帧，每帧 42.6667 ms，每声道 9,861,120 个采样，205.440 秒。双声道 RMS 为 0.067406（−23.43 dBFS），峰值 0.405052（−7.85 dBFS），无触顶。按每帧双声道 RMS ≤ −80 dBFS 计，80 帧静音（1.6615%），分布在曲首与曲尾。本轮一次顺序读取和 PCM 收集耗时 0.867349 秒（每帧约 0.1801 ms），不计打开索引、写盘、统计和 seek。帧边界相邻样本差值的 RMS 为全曲相邻差值 RMS 的 0.986 倍。本轮 57 个定位点与连续解码的最大采样差按八位小数显示为 0.00000000。

另用同曲的本地 `4300` 文件做内容核对。两份音频转为单声道后，AC-4 相对该下混约晚 2,082 个采样（43.375 ms）。按此偏移对齐后，波形相关系数为 0.859，100 ms RMS 包络相关系数为 0.963。两种编码和混音不同，该结果只用于检查音乐内容与时序，不作为标准参考 PCM，也不据此强制裁剪。

桌面回归用同一文件模拟已知和未知总长度的下载，只送达前 32 KiB 时即验证起播和 40 ms 缓冲，随后验证 63.25 秒处的切换。该测试无需声卡或 QQ 网络服务，未覆盖真实 CDN、设备输出或主观听音。

#### QQ 3000 的 PCM 回归

在项目根目录设置本节开头的离线环境。下列[全曲测试](../crates/luma-codec/tests/dts_local.rs)默认输出 32 位浮点立体声 WAV。`LUMA_DTS_SURROUND` 额外验证六声道，省略时只测立体声。所有输入和导出文件均留在 `checks/tmp`，默认测试使用[纯 Rust 合成 MP4](../crates/luma-codec/src/probe_tests/dts_pcm.rs)。

```powershell
$env:LUMA_DTS_INPUT = "$PWD\checks\tmp\dtsx-plain.bin"
$env:LUMA_DTS_WAV = "$PWD\checks\tmp\dtsx-plain-dec.wav"
$env:LUMA_DTS_SURROUND = "1"
cargo test --offline --release -p luma-codec --test dts_local -- --ignored --nocapture
cargo test --offline -p luma-music dts_file_and_progressive_replacement -- --ignored --nocapture
```

| 检查 | 本机结果 |
| --- | --- |
| 容器与输出 | 10,398 包，222 个同步点，每包每声道 1,024 点（21.333333 ms），输出每声道 10,647,552 点，221.824 秒，包含最后一次 flush |
| 立体声 | RMS 0.14577320（−16.73 dBFS），峰值 0.68607408（−3.27 dBFS），无触顶或非有限值，53 包双声道 RMS ≤ −80 dBFS（0.5097%） |
| 连续性与定位 | 包边界差分 RMS / 全曲差分 RMS 为 0.999839。75 处定位与连续输出的最大绝对误差为 0，包含同步点两侧、末包和精确 EOF |
| 六声道 | 原始合成峰值 1.3167353，统一预留 3.01 dB 后峰值 0.93107241，无触顶。LFE 在 188 Hz 以下的能量占比为 99.9957% |
| 本机 release 耗时 | 1.187624 秒（每包约 0.1142 ms），含顺序读包与立体声 PCM 收集，不含打开索引、写盘、统计、seek 和第二次六声道解码 |
| 桌面端 | 已知和未知总长度均在收到前 64 KiB 时通过 40 ms 预热。完整下载后验证 63.25 秒处的音质切换和最后 10 ms 的读取 |

用 [almirus/DTSX_decoder 75edfa09](https://github.com/almirus/DTSX_decoder/tree/75edfa09) 的独立 5.1 输出交叉核验。Luma 去掉一包预读延迟并补齐尾包，较该渲染器输出提前 1,312 点（27.333 ms）。仅在对照时对齐这一固定偏移，六路波形相关系数为 0.99915–0.99983。立体声下混和限幅策略不同，左右波形相关系数均约 0.9703。对照程序采用 [PolyForm Noncommercial 1.0.0](https://github.com/almirus/DTSX_decoder/blob/75edfa09/LICENSE)，仅在独立研究环境核对行为。Luma 源码、构建、播放和回归均不依赖该项目或诊断文件。以上测试未使用官方一致性向量、QQ CDN 或真实声卡。

### 2.3 分期覆盖范围（规划，当前进度见 §6.1）

| 分期 | 目标格式与规范 | 输出声道策略 | 覆盖场景 |
| :--- | :--- | :--- | :--- |
| **Phase 1（首版可用）** | **容器**：自研轻量 ISO BMFF 解封装（`ac-4`/`dtsc`/`dtsh`/`dtsl`/`dtse`/`dtsx`）<br>**AC-4**：ETSI TS 103 190-1/-2 立体声、5.1 声道（ASF/SSF、A-CPL、A-SPX）+ A-JOC 对象解码与立体声/双耳（Binaural）下混 | 默认输出 48 kHz（或 44.1 kHz）立体声 `f32` PCM，可选 5.1 多声道直通 | QQ 4000「杜比全景声」（`D008`/`D0M8`）与本地 `.m4a`/`.ac4` |
| **Phase 2（DTS 5.1 Core）** | **DTS Core**：ETSI TS 102 114 Core（16-bit/14-bit BE/LE）+ 5.1 声道 + XCh（6.1）+ X96（96 kHz）+ XXCh（7.1） | 立体声下混（ITU-R BS.775）或 5.1/7.1 直通 | 本地 `.dts`/`.mp4`（`dtsc`/`dtsh`）及兼容 Core 层的流媒体 |
| **Phase 3（DTS-HD MA / XLL）** | **DTS-HD MA**：ETSI TS 102 114 ExSS（`0x64582025`）+ XLL（`0x41A29547`）无损残差重构（Band 0/1、24-bit/48–192 kHz） | 无损直出 `f32`（24-bit 完整精度）或立体声下混 | 本地无损 DTS-HD MA（`dtsh`/`dtsl`）与蓝光提取音轨 |
| **Phase 4（DTS-UHD / DTS:X）** | ETSI TS 103 491 Profile 2（`dtsx` + `udts`）及后续空间渲染 | 当前支持 Profile 2 立体声和 5.1（分配模型 0–5）；Profile 3（`dtsy`）已识别并拒绝，双耳与对象渲染待实现 | QQ `3000` 的声道式混音优先于 M4 实施 |
| **可选扩展（Out of Scope for v1）** | E-AC-3（`ec-3`，QQ 4300 `D005`）内置纯 Rust 解码，彻底移除 [`src/transcode.rs`](../src/transcode.rs) 的外部 `ffmpeg` 路径 | 立体声 / 5.1 | QQ 4300 及本地 Dolby Digital Plus 文件 |

---

## 3. 容器与码流结构逐层拆解

> **严谨性约定**：以下字段与位宽均依据 ETSI 公开标准（TS 103 190-1/-2、TS 102 114、TS 103 491）与 ISO/IEC 14496-12 梳理；凡涉及复杂条件分支或可选扩展表中未逐位核对官方 PDF 原文的字段，均显式标注 **「需对照规范核实」**，编码实现时必须对照对应条款 PDF 二次确认。

### 3.1 第 1 层：ISO BMFF / MP4 轻量解封装层

Symphonia 的 `isomp4` 不识别 `ac-4`/`dtsc`/`dtsh`/`dtsl`/`dtse`/`dtsx` 的 `stsd` atom，且 `rodio` 无法外部注入 `isomp4` 扩展。自研一个只面向音频轨道的轻量 MP4 解封装器（约 800–1,200 行 Rust）既简洁又完全可控。

#### 关键 Box 树与字节偏移

```text
File / Progressive Reader
├── ftyp (offset 0): [size:4][b"ftyp":4][major_brand:4][minor_version:4][compatible_brands:4*N]
├── moov (Movie Box — fast-start 在 mdat 前；non-fast-start 在 mdat 后)
│   ├── mvhd: movie timescale (u32), duration (u32/u64)
│   └── trak (遍历查找 hdlr.handler_type == b"soun")
│       ├── tkhd: track_id, duration
│       ├── edts / elst (可选): media_time 起始裁剪（gapless / encoder delay）
│       └── mdia
│           ├── mdhd: version(1B), flags(3B), ..., timescale(u32), duration(u32/u64)
│           ├── hdlr: handler_type == b"soun"
│           └── minf / stbl (Sample Table)
│               ├── stsd: FullBox + entry_count(u32) + AudioSampleEntry
│               │   ├── +0..4   size (u32 BE)
│               │   ├── +4..8   coding_fourcc: b"ac-4" | b"dtsc" | b"dtsh" | b"dtsl" | b"dtse" | b"dtsx"
│               │   ├── +8..14  reserved (6B = 0)
│               │   ├── +14..16 data_reference_index (u16 BE)
│               │   ├── +16..24 reserved (8B; QuickTime v1/v2 时含 version u16)
│               │   ├── +24..26 channelcount (u16 BE)
│               │   ├── +26..28 samplesize (u16 BE, 常为 16)
│               │   ├── +28..32 pre_defined + reserved (4B)
│               │   ├── +32..36 samplerate (16.16 fixed-point u32 BE, 整数采样率 = raw >> 16)
│               │   └── +36..   CodecSpecificBox: b"dac4" | b"ddts" | b"udts"
│               ├── stts: (sample_count, sample_delta)[]  ──► 样本时间戳与精确 seek 映射
│               ├── stsc: (first_chunk, samples_per_chunk, sdi)[] ──► sample → chunk
│               ├── stsz: sample_size(u32), sample_count(u32), entry_size[] ──► 每帧字节长
│               ├── stco / co64: chunk_offset (u32 / u64)[] ──► 绝对文件偏移
│               └── stss (可选): 同步样本表（对于 AC-4 I-frame / DTS-UHD Sync Frame 定位至关重要）
├── moof (分片 fMP4/DASH，若存在 mvex/trex)
│   └── traf / tfhd + tfdt + trun ──► 分片内 sample 偏移与时长
└── mdat: 原始音频帧载荷（每个 sample 对应 1 个 raw_ac4_frame 或 1 个 DTS/DTS-UHD 访问单元）
```

**加密内容安全边界**（沿用 [`src/transcode.rs`](../src/transcode.rs) L125–L148 原则）：若 `stsd` 中出现 `enca`、`sinf`、`tenc`、`pssh`、`schm` 等 DRM/CENC 盒，立即返回 `CodecError::EncryptedStream`，不尝试解码。

---

### 3.2 第 2 层：Dolby AC-4（ETSI TS 103 190-1 & TS 103 190-2）

#### 3.2.1 封装差异：裸流 Sync Frame vs ISO BMFF Sample

- **裸流 / 传输流（ETSI TS 103 190-1 Annex G `ac4_sync_frame`）**：
  - `+0..2`：`sync_word`（16 bit BE）：
    - `0xAC40`：无尾部 CRC；
    - `0xAC41`：载荷后紧跟 16-bit `crc_word`。
  - `+2..4`：`frame_size`（16 bit BE）：
    - 若 `!= 0xFFFF`，即 `raw_ac4_frame` 字节数；
    - 若 `== 0xFFFF`，续读后续 3 字节（24 bit BE）作为扩展 `frame_size`（`+4..7`）。
  - 载荷：`raw_ac4_frame`（长度 = `frame_size` 字节）。
  - 仅 `0xAC41` 带 2 字节 `crc_word`。按 ETSI TS 103 190-1 G.4.2 使用多项式 `0x8005`，初值 `0x0000`，不反射、不做最终异或。校验覆盖包含扩展尺寸的 `frame_size` 与 `raw_ac4_frame`，排除 `sync_word`。
- **ISO BMFF（MP4 `ac-4` 轨道，ETSI TS 103 190-2 Annex E）**：
  - 每个 MP4 sample **直接就是一个 `raw_ac4_frame`**（不含 `0xAC40`/`0xAC41` 与外层 `frame_size`），但解封装层仍应做防御性检查：若前 2 字节恰好为 `0xAC40`/`0xAC41` 且尺寸匹配，则自动剥离 sync 头。
  - 配置信息位于 `stsd/ac-4/dac4`（`AC4SpecificBox`，承载 `ac4_dsi_v1`）：
    - `ac4_dsi_version`（3b，通常为 `1`）
    - `bitstream_version`（7b，通常为 `2` 表示 Part 2）
    - `fs_index`（1b：`0 = 44.1 kHz`，`1 = 48 kHz`）
    - `frame_rate_index`（4b，见下表）
    - `n_presentations`（9b）
    - 可选 `b_program_id`、`short_program_id`（16b）、`b_uuid`（128b）、`ac4_bitrate_dsi`、随后紧跟 `n_presentations` 组 `ac4_presentation_v1_dsi`（含 `presentation_version`、`pres_bytes`、I-frame 标记、声道/对象类型、是否启用 A-JOC / Dolby Atmos 标记 `b_dolby_atmos` 等；**各子字段条件位宽需对照 ETSI TS 103 190-2 Annex E.6 逐位核实**）。

#### 3.2.2 `raw_ac4_frame` 与 `ac4_toc()` 逐位结构

每个 `raw_ac4_frame` 由 **TOC（Table of Contents）** + **多个 Substream（音频子流与 EMDF 元数据子流）** + **字节对齐填充** 组成：

```text
raw_ac4_frame()
├── ac4_toc()
│   ├── bitstream_version          : u(2)   // 0..2; 若 == 3 则读取变长扩展 variable_bits(2)
│   ├── sequence_counter           : u(10)  // 帧序号（用于检测丢帧与拼接）
│   ├── b_wait_frames              : u(1)   // 1 => 读 wait_frames: u(3); 若 wait_frames > 0 读 br_code: u(2)
│   ├── fs_index                   : u(1)   // 0 => 44100 Hz, 1 => 48000 Hz
│   ├── frame_rate_index           : u(4)   // 见表 3.2-1（与 fs_index 共同决定每帧样本数）
│   ├── b_iframe_global            : u(1)   // 1 => 全局关键帧（可作为 seek 落点）
│   ├── b_single_substream         : u(1)   // 1 => 仅 1 个隐式 presentation；0 => 解析多 presentation
│   │   ├── [if 0] b_more_presentations : u(1)
│   │   │   └── n_presentations (若 0 则 u(1)+1? 或变长；需对照 TS 103 190-2 Clause 4.3.3.2.1 核实)
│   ├── [if bitstream_version == 1] ... (Part 1 旧格式)
│   ├── [if bitstream_version == 2] (Part 2 沉浸式，QQ 4000 主流版本)
│   │   ├── b_payload_base         : u(1)   // 可选 payload_base_minus1: u(5)
│   │   ├── for p in 0..n_presentations:
│   │   │   └── ac4_presentation_v1_info()  // presentation_version, presentation_config,
│   │   │                                   // b_add_emdf_substreams, mdcompat, presentation_id,
│   │   │                                   // substream_group_index[], dsi_frame_rate_multiply_info 等
│   │   ├── for g in 0..n_substream_groups:
│   │   │   └── ac4_substream_group_info()  // b_substreams_present, b_hsf_ext, b_channel_coded,
│   │   │       │                           // n_lf_substreams, content_type, language_tag
│   │   │       ├── [if b_channel_coded == 1] ac4_substream_info_chan()
│   │   │       │   └── ch_mode (变长: 0=Mono, 1=Stereo, 2=3.0, 3=5.0, 4=5.1, ...; 7.1.4 等走扩展编码)
│   │   │       │       b_4_back_channels_present, b_centre_present, top_channels_present,
│   │   │       │       b_sf_multiplier (96/192 kHz 倍频标志), b_bitrate_info, b_substream_index
│   │   │       └── [if b_channel_coded == 0] ac4_substream_info_ajoc() / ac4_substream_info_obj()
│   │   │           └── b_ajoc (1 => A-JOC 参数化对象编码, 0 => 离散对象 ISF/Obj),
│   │   │               b_static_dmx, n_dmx_objects_minus1, n_fullband_dmx_signals_minus1,
│   │   │               n_fullband_upmix_signals_minus1, b_lfe, ...
│   ├── substream_index_table()             // 给出每个 substream 的精确字节长度（支持跳过不播放的 presentation！）
│   └── byte_align()
├── for s in active_substreams:
│   └── ac4_substream_data(s)               // 按 substream_index_table 偏移直接切片解码
└── emdf_container() (可选)                 // 动态响度、对白增强、对象 OAMD 元数据
```

**表 3.2-1：`fs_index` 与 `frame_rate_index` 对应帧长（ETSI TS 103 190-1 表 83、84、87 / TS 103 190-2 表 47、E.1）**：

| `fs_index` | 采样率 | 常见 `frame_rate_index` | 帧率 (fps) | 每帧 PCM 样本数（单声道） |
| :--- | :--- | :--- | :--- | :--- |
| `0` | 44,100 Hz | `13` | 21.5332 (`44100/2048`) | `2048` |
| `1` | 48,000 Hz | `0` / `1` | 23.976 / 24 | `2002` / `2000` |
| `1` | 48,000 Hz | `2` / `3` / `4` | 25 / 29.97 / 30 | `1920` / `1601.6`（见下方相位序列）/ `1600` |
| `1` | 48,000 Hz | `5` / `6` / `7` / `8` / `9` | 47.95 / 48 / 50 / 59.94 / 60 | `1001` / `1000` / `960` / `800.8` / `800` |
| `1` | 48,000 Hz | `10` / `11` / `12` | 100 / 119.88 / 120 | `480` / `400.4` / `400` |
| `1` | 48,000 Hz | `13` | 23.4375 (`48000/2048`) | `2048`（42.67 ms/帧） |

上表列出基准采样率下每个访问单元的输出长度。索引 14、15 保留。48 kHz 下，索引 3、8、11 分别按 `[1601,1602,1601,1602,1602]`、`[800,801,801,801,801]`、`[400,400,401,400,401]` 循环。初始相位取 `sequence_counter % 5`，拼接标记 0 延续上一包的下一相位。96/192 kHz 在分数时长上先乘 2/4 再按相邻累计值之差取整。MP4 的 240,000 和 48,000 时间基分别校验原始时长，定位后从预滚包恢复相位。

#### 3.2.3 AC-4 核心信号处理与 PCM 重建

解码依据 ETSI TS 103 190-1 V1.4.1 和 TS 103 190-2 V1.3.1。以下范围适用于 `Ac4Decoder` 和以它播放的 MP4。测试直接从本地 TS 取包，播放器没有新增通用 TS 或裸 `.ac4` 解封装。

| 能力 | 支持范围 | 覆盖情况 |
| :--- | :--- | :--- |
| 帧率和采样率 | `fri` 0–13，44.1 kHz 仅 13，48 kHz 全部，96/192 kHz 的 SIMPLE 与 HSF 扩展。表 87 允许时每包 1、2 或 4 个核心帧。多核心共用单个 HSF 索引，按表 17 的字节边界连续取块 | 实流为 48 kHz 的 3、13。其余帧率、倍频、打包及 HSF 由合成帧覆盖 |
| 声道式呈现 | 模式 0–4 分别为单声道、双声道、3.0、5.0、5.1。v2 IMS 的两种特殊码字解析为预渲染立体声 | QQ 4000、believer、三组 ATSC 3.0 实流和合成 MP4 |
| ASF 与 A-SPX | SIMPLE、ASPX，含 5_X 四种编码配置、LFE、M/S、SAP、反压扩及高频重建 | 实流 5.1 全为编码配置 0，其他配置有合成测试 |
| A-CPL | 双声道 ASPX_ACPL_1/2，5_X ASPX_ACPL_1/2/3。24 本 Huffman 码表、频率与时间差分、反量化、平滑和阶跃插值、去相关、瞬态衰减、重建 | **仅合成验证**，包括 744 个码字和五种模式的完整帧。无真实 A-CPL 码流或权威参考 PCM |
| 输出 | `StereoDownmix` 默认双声道，`MultichannelPassthrough` 保留原声道数，六声道交错顺序为 FL、FR、FC、LFE、SL、SR | 对照声道独立激励及实流逐点重混 |

**呈现选择与诊断**　探针按 DSI 的主呈现模式解释声道数，单独保存表 E.14 的核心模式。播放按首包 TOC 选择单组、单音频子流的独立呈现，允许 MP4 样本项写 2 而实际为 5.1。指定 `preferred_presentation` 时按呈现 ID 选择，缺省 ID 用从零开始的序号。未指定时立体声输出优先双声道，多声道输出优先声道数较多的可用呈现。多呈现自动选择时用独立状态试解候选首包，可以跳过仅在音频载荷中标明的 SSF。显式 ID 优先于同值序号，选定后不会合并不同呈现。SSF、A-JOC、对象、7.x/9.x/22.2、多组或多子流混合、对话增强混合、双耳渲染、旧版多声道及旧版 A-CPL、跨访问单元的 `frame_rate_fraction` 拆包均不支持。错误包含呈现编号及原因，SSF 在读取实际音频前端时报告。损坏的长度、索引和相位单独报错。

**频谱与时钟**　表 37 仅在基准帧长至少 1,536 时读取长帧位，变换长度字段为 2 位。按表 100–108 和附录 B 选择窗组、标度因子带与位宽。先解谱线、噪声填充和声道预测，再按表 178–181 的矩阵重建，使用相邻窗长度进行 KBD 加窗和重叠相加。8 种基准帧长的对齐参数如下，单位依次是 PCM 样本和核心帧。

| 基准帧长 | 2048 | 1920 | 1536 | 1024 | 960 | 768 | 512 | 384 |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `d_pcm` | 352 | 288 | 96 | 1056 | 960 | 672 | 1312 | 864 |
| `d_ctrl` | 1 | 1 | 1 | 2 | 2 | 2 | 4 | 4 |

**扩展与输出**　A-SPX 分组读取前置、环绕及中置的包络和交越频带。64 带 QMF 采用 6 或 3 个时隙的历史。压扩、A-CPL 和下混控制按核心帧排队，LFE 与直接编码的低频边带保留相同的时间对齐。按 §6.2.17.4 和表 217、218 使用 Lo/Ro 或 Lt/Rt 系数，默认中置及同侧环绕为 1/√2，默认不混入 LFE，码流指定增益时按元数据处理。最后按 25/24、15/16 或 25/24 × 1001/1000 做有历史的 96 抽头窗化 sinc 重采样，延迟 48 个输入样本。索引 13 直接输出，不经过重采样。

**电平与限制**　使用本机广播样本校准 A-SPX 直通频带及 LFE 的 16 位满幅，保留原压扩路径及 SIMPLE 的 24 位满幅。没有按曲目或帧做响度归一化。该换算、动态配置切换和绝对时延尚未对照授权参考解码器。A-SPX 在首个配置帧到来前仅输出低频，A-CPL 需要先取得配置。不同 A-SPX 分组间的模式切换重建滤波历史，未验证无缝衔接。暂不应用完整 DRC、对象渲染和编辑列表裁剪。

**本机回归**　QQ 4000 的 4,815 帧包含 4,162 个长窗和 653 个短窗或混合窗，believer 的 4,805 帧走 SIMPLE。每声道分别为 9,861,120 和 9,840,640 个采样。两份交错 f32le 与改前逐字节相同。以下各行的帧数、每声道样本数按 0x32（5.1）和 0x33（双声道）列出。下混与另一音轨在 ±100 ms 内搜索偏移后比较，未调整增益。频带功率取 5.1 的前两路，单位 dBFS。

| TS | 帧数 | 每声道采样 | 初相 | 对齐偏移（采样） | Pearson / RMSE | 19–20 kHz 开启 / 旁路高频生成 |
| :--- | :--- | :--- | ---: | ---: | :--- | :--- |
| KDAF | 900 / 900 | 1,441,440 / 1,441,440 | 0 | −282 | 0.050126 / 0.060742 | −123.03 / −141.79 |
| WJCT | 869 / 870 | 1,391,790 / 1,393,392 | 0 | +1,374 | 0.992742 / 0.018885 | −92.85 / −136.72 |
| atsc3-aspx-num-env | 1,349 / 1,350 | 2,160,559 / 2,162,160 | 3 | −3,257 | 0.876361 / 0.019848 | −94.87 / −139.80 |

三组共 6,238 个完整包逐帧通过，另对 3,118 个 5.1 包下混。跳过首秒，按原生六声道独立重混与解码器双声道结果的最大绝对差为 1.79×10⁻⁷。KDAF 两轨相关性不足以作同内容参考。WJCT 的 FC、LFE、SL、SR 在全部 869 帧均未编码有效 ASF 频带，LFE 静音，另三路仅有极低扩展噪声。atsc3 从非 I 帧开始，前两帧无高频配置，0x32 末尾仅到达 722/794 字节，未计入完整帧。不同 PID 的编码和混音独立，上述相关性仅检查内容与时序。

按 §2.2 设置离线环境及 QQ 样本路径后复测。基线目录需包含改前导出的 `ac4-qq-before.f32` 与 `ac4-believer-before.f32`，均为交错双声道小端浮点数据。

```powershell
$env:LUMA_AC4_TS_DIR = "$env:TEMP\vectors\ac4"
$env:LUMA_AC4_BELIEVER = "$env:LUMA_AC4_TS_DIR\believer.mp4"
$env:LUMA_AC4_BASELINE_DIR = $env:TEMP
cargo test --offline --release -p luma-codec --test ac4_ts -- --ignored --nocapture
cargo test --offline --release -p luma-codec --test ac4_regression -- --ignored --nocapture
```

#### 3.2.4 AC-4 同步帧与 TOC 解析伪代码（Rust 风格）

```rust
/// IBM CRC-16 (poly 0x8005, init 0x0000), ETSI TS 103 190-1 G.4.2
fn ac4_crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0x0000;
    for &b in data {
        crc ^= u16::from(b) << 8;
        for _ in 0..8 {
            crc = if (crc & 0x8000) != 0 {
                (crc << 1) ^ 0x8005
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// 从裸流字节切片中解析一个 ac4_sync_frame，返回 (raw_frame_slice, consumed_bytes)
fn parse_ac4_sync_frame(buf: &[u8]) -> Result<(&[u8], usize), CodecError> {
    if buf.len() < 4 {
        return Err(CodecError::NeedMoreData);
    }
    let sync = u16::from_be_bytes([buf[0], buf[1]]);
    let has_crc = match sync {
        0xAC40 => false,
        0xAC41 => true,
        _ => return Err(CodecError::InvalidSync),
    };
    let size16 = u16::from_be_bytes([buf[2], buf[3]]);
    let (header_len, frame_size) = if size16 == 0xFFFF {
        if buf.len() < 7 {
            return Err(CodecError::NeedMoreData);
        }
        let s24 = ((buf[4] as usize) << 16) | ((buf[5] as usize) << 8) | (buf[6] as usize);
        (7usize, s24)
    } else {
        (4usize, size16 as usize)
    };
    let crc_len = if has_crc { 2 } else { 0 };
    let total = header_len
        .checked_add(frame_size)
        .and_then(|n| n.checked_add(crc_len))
        .ok_or(CodecError::InvalidData("ac4 frame_size overflow"))?;
    if buf.len() < total {
        return Err(CodecError::NeedMoreData);
    }
    if has_crc {
        let expected = u16::from_be_bytes([buf[header_len + frame_size], buf[header_len + frame_size + 1]]);
        let actual = ac4_crc16(&buf[2..header_len + frame_size]);
        if actual != expected {
            return Err(CodecError::ChecksumMismatch);
        }
    }
    Ok((&buf[header_len..header_len + frame_size], total))
}

/// 解析 raw_ac4_frame 前导 TOC 公共头
fn parse_ac4_toc_header(br: &mut BitReader<'_>) -> Result<Ac4TocHeader, CodecError> {
    let mut bitstream_version = br.read_u32(2)?;
    if bitstream_version == 3 {
        bitstream_version += read_variable_bits(br, 2)?;
    }
    let sequence_counter = br.read_u32(10)? as u16;
    let wait_frames = if br.read_bool()? {
        let w = br.read_u32(3)? as u8;
        if w > 0 {
            let _br_code = br.read_u32(2)?;
        }
        w
    } else {
        0
    };
    let fs_index = br.read_u32(1)? as u8; // 0 = 44.1 kHz, 1 = 48 kHz
    let frame_rate_index = br.read_u32(4)? as u8;
    let iframe_global = br.read_bool()?;
    let single_presentation = br.read_bool()?;
    Ok(Ac4TocHeader {
        bitstream_version,
        sequence_counter,
        wait_frames,
        fs_index,
        frame_rate_index,
        iframe_global,
        single_presentation,
    })
}
```

---

### 3.3 第 3 层：DTS 家族（ETSI TS 102 114 & ETSI TS 103 491）

DTS 家族在 MP4 容器中存在两大技术分支，**必须区分清楚**：

| 分支 | 标准文档 | MP4 `stsd` FourCC | 配置 Box | 典型形态 |
| :--- | :--- | :--- | :--- | :--- |
| **DCA / DTS-HD 家族** | ETSI TS 102 114 | `dtsc`（Core）<br>`dtsh`（Core+ExSS/HD）<br>`dtsl`（无 Core 纯 XLL）<br>`dtse`（LBR/Express） | `ddts` (`DTSSpecificBox`) | 传统 5.1 Core、6.1/7.1、96 kHz、DTS-HD MA 无损、蓝光 DTS:X（XLL 内嵌对象/高度） |
| **DTS-UHD / DTS:X 流媒体** | ETSI TS 103 491 | `dtsx`、`dtsy` | `udts` (`DtsUhdSpecificBox`) | 本机 `3000` 向量使用 Profile 2 完整 5.1 声道混音；Profile 3（`dtsy`）只识别不播放 |

#### 3.3.1 MP4 配置盒：`ddts` 与 `udts`

- **`ddts` (`DTSSpecificBox`)**（ETSI TS 102 114 Annex E / ISO BMFF）：
  - `DTSSamplingFrequency`（32b BE，Hz）
  - `maxBitrate`（32b BE，bps）
  - `avgBitrate`（32b BE，bps）
  - `pcmSampleDepth`（8b：`16` 或 `24`）
  - `FrameDuration`（2b：`0=512`, `1=1024`, `2=2048`, `3=4096` 样本）
  - `StreamConstruction`（5b：标识 Core / XCh / X96 / XXCh / XLL / LBR 组合）
  - `CoreLFEPresent`（1b）、`CoreLayout`（6b）、`CoreSize`（14b）、`StereoDownmix`（1b）、`RepresentationType`（3b）、`ChannelLayout`（16b）、`MultiAssetFlag`（1b）、`LBRDurationMod`（1b）、`ReservedBoxPresent`（1b）、`Reserved`（5b）。
- **`udts` (`DtsUhdSpecificBox`)**（ETSI TS 103 491 B.2.2.3）
  - 包含 `DecoderProfileCode`（6b，0 对应 Profile 2）、`FrameDurationCode`（2b）、`MaxPayloadCode`（3b）、`NumPresentationsCode`（5b）、`ChannelMask`（32b）、`BaseSamplingFrequencyCode`（1b）、`SampleRateMod`（2b）、`RepresentationType`（3b）、`StreamIndex`（3b）、扩展盒标记和可选 presentation ID。

#### 3.3.2 DTS Coherent Acoustics Core（ETSI TS 102 114）逐层拆解

##### A. 全部核心与扩展同步字（已核实 ETSI TS 102 114 / FFmpeg `dca_syncwords.h`）

| 同步字（Hex） | 名称 | 用途 |
| :--- | :--- | :--- |
| `0x7FFE8001` | `SYNC_CORE_16BE` | 标准 16-bit 大端 Core 帧头（MP4/常见 `.dts`） |
| `0xFE7F0180` | `SYNC_CORE_16LE` | 16-bit 小端字节交换 Core 帧（如 WAV 封装 DTS） |
| `0x1FFFE800` | `SYNC_CORE_14BE` | 14-bit 大端 Core 帧（DTS-CD，每 16 bit 仅低 14 bit 有效） |
| `0xFF1F00E8` | `SYNC_CORE_14LE` | 14-bit 小端 Core 帧（DTS-CD） |
| `0x64582025` | `SYNC_EXSS` | 扩展子流头（Extension Substream，DTS-HD 容器层） |
| `0x5A5A5A5A` | `SYNC_XCH` | XCh 扩展（6.1 后中置声道） |
| `0x1D95F262` | `SYNC_X96` | X96 扩展（96 kHz 高频子带扩展） |
| `0x47004A03` | `SYNC_XXCH` | XXCh 扩展（7.1 及更多离散声道） |
| `0x655E315E` | `SYNC_XBR` | XBR 扩展码率子带残差 |
| `0x41A29547` | `SYNC_XLL` | XLL 无损扩展（DTS-HD Master Audio） |
| `0x0A801921` | `SYNC_LBR` | LBR 低码率扩展（DTS Express） |
| `0x40411BF2` | `SYNC_UHD_FTOC_SYNC` | DTS-UHD（ETSI TS 103 491）Sync Frame FTOC |
| `0x71C442E8` | `SYNC_UHD_FTOC_NONSYNC` | DTS-UHD Non-Sync Frame FTOC |

##### B. Core Frame Header 字段与位域（紧跟 32-bit `SYNC`）

| 偏移（bit） | 字段 | 位宽 | 含义 |
| :--- | :--- | :---: | :--- |
| 0 | `SYNC` | 32 | `0x7FFE8001`（若为 14-bit/LE 先经流重组器转为标准大端比特流） |
| 32 | `FTYPE` | 1 | `1` = 正常帧，`0` = 结束帧（termination frame） |
| 33 | `SHORT` | 5 | 结束帧的补齐量为 `SHORT + 1` 个 PCM 采样，正常帧填 `31` |
| 38 | `CPF` | 1 | CRC 存在标志（`1` = 存在 16-bit `HCRC`，多项式 CRC-CCITT `0x1021`） |
| 39 | `NBLKS` | 7 | 每帧 PCM 样本块数 = `NBLKS + 1`（每块 32 样本；常见 `NBLKS = 15` → 512 样本/帧，或 `31` → 1024） |
| 46 | `FSIZE` | 14 | Core 帧总字节数 = `FSIZE + 1`（合法范围 `95..=16383` → 96..=16384 字节） |
| 60 | `AMODE` | 6 | 声道配置码（`0`=Mono、`2`=L+R、`9`=5.0 C+L+R+SL+SR 等；结合 `LFF` 构成 5.1） |
| 66 | `SFREQ` | 4 | 采样率查表（`1`=8k, `2`=16k, `3`=32k, `6`=11.025k, `7`=22.05k, `8`=44.1k, `11`=12k, `12`=24k, `13`=48k） |
| 70 | `RATE` | 5 | 目标码率索引（如 `15`=768 kbps、`24`=1536 kbps、`29`=Open） |
| 75 | `FIXEDBIT` | 1 | 保留（原 `MIX`，必须为 0） |
| 76 | `DYNF` | 1 | 内嵌动态范围标志 |
| 77 | `TIMEF` | 1 | 内嵌时间戳标志 |
| 78 | `AUXF` | 1 | 辅助数据标志 |
| 79 | `HDCD` | 1 | HDCD 源标志 |
| 80 | `EXT_AUDIO_ID` | 3 | 扩展音频类型（`0`=XCh、`2`=X96、`6`=XXCh 等，见表 5-11） |
| 83 | `EXT_AUDIO` | 1 | 是否包含帧内扩展音频 |
| 84 | `ASPF` | 1 | 音频同步字插入标志 |
| 85 | `LFF` | 2 | 低频效果声道（LFE）标志：`0`=无、`1`=128x 插值、`2`=64x 插值（最常见） |
| 87 | `HFLAG` | 1 | 预测器历史标志（`0` = 清零历史，可用于随机访问/seek 恢复） |
| 88 | `HCRC` | 0/16 | 仅 `CPF == 1` 时读取。§5.4.2 明确要求忽略其校验结果 |
| +0 | `FILTS` | 1 | 多速率插值器切换（`0`=非完美重构 FIR，`1`=完美重构 PR FIR，决定 512 阶 QMF 系数表） |
| +1 | `VERNUM` | 4 | 编码器修订号（`6`/`7` 常见） |
| +5 | `CHIST` | 2 | 复制历史 |
| +7 | `PCMR` | 3 | 源 PCM 位深与 ES 矩阵环绕标志（16/20/24-bit） |
| +10 | `SUMF` / `SUMS` | 1+1 | 前置/环绕和差编码标志 |
| +12 | `DIALNORM` / `DNG` | 4 | 由 `VERNUM` 决定的对白归一化信息，默认不施加增益 |

##### C. Core 子帧解码与合成

1. [sync.rs](../crates/luma-codec/src/dts/sync.rs) 解析 16/14 位大小端帧头。14 位流的物理长度为 `ceil((FSIZE + 1) × 8 / 14) × 2` 字节。[core.rs](../crates/luma-codec/src/dts/core.rs) 复用解包缓冲区。内部 `nblks` 已加一，通常 16 块，每块输出 32 点，即每帧每声道 512 点。X96 每块输出 64 点。终止帧按声明的块数输出，末尾不完整的子子帧在内部按 8 块处理。
2. 主音频头按字段跨声道读取活动带数、VQ 起点、联合强度源和码本。子帧侧信息控制位分配、过渡位置、比例因子和四阶预测。低频使用 Huffman、四值分组基数码或二补码。高频 VQ 每个索引提供 32 个值。反量化和预测使用 24 位带符号子带采样，再恢复联合强度与前后和差声道。
3. [qmf.rs](../crates/luma-codec/src/dts/qmf.rs) 用余弦基矩阵和 16 槽多相延迟线合成 32 带 PR/NPR 或 64 带 X96。LFE 以 64 或 128 倍插值。默认不应用 DRC、对白增益或 HDCD 扩展。Core 头没有单独的去加重滤波选择位。
4. [core_layout.rs](../crates/luma-codec/src/dts/core_layout.rs) 支持 AMODE 0–9。多声道按 WAVE 顺序输出 `FL FR FC LFE BL BR BC SL SR` 中实际存在的声道。默认按 BS.775 的 Lo/Ro 比例下混，前左右为 1，中置和同侧环绕为 1/√2，单后中置向两侧各送 0.5，双环绕对每侧各取 0.5。忽略 LFE，左右同增益归一化，防止相干叠加过载。
5. `strict_crc` 检查 ExSS 与支持的扩展头及 XLL 声明的校验段。旧版 Core 的 HCRC、AHCRC、SICRC、OCRC 按 §5.4–5.7 读过，规范明确禁止验证这四个字段。DSYNC、长度、保留值和声道边界始终检查。

码表来源见源码注释。Annex D.5 的 62 组 Huffman 码本用 V1.2.1 交叉核对 D65 和 D129。QMF、LFE 来自 D.8/D.9。D.10 只列结构和定点格式，缺失的 4,096 组四阶 ADPCM 系数和 1,024 组高频 VQ 通过本机合成激励与参考 PCM 测量获得，详见 [core_vq.rs](../crates/luma-codec/src/dts/core_vq.rs)。构建和播放都不需要 FFmpeg。

#### 3.3.3 ExSS、声道扩展和 XLL

- [exss.rs](../crates/luma-codec/src/dts/exss.rs) 按 §7 的演示、资产、描述符和组件长度定位默认演示的主资产。可使用 Core 后随 ExSS 或 ExSS 内嵌的兼容 Core（重映射同步字 `0x02B09261`）。首包选择解码层，避免播放途中改变声道数或采样率。
- XCh 增加后中置并可撤销 ES 环绕矩阵。XXCh 支持一个扩展声道集、合计最多 8 声道和相应矩阵还原。XBR 叠加额外子带残差。X96 解析帧内或 ExSS 高频数据，含低带残差和噪声填充。本机实测 X96 修订号 1 和 8。DTS-HD High Resolution 的有损扩展不能据此认定为 MA。
- [xll.rs](../crates/luma-codec/src/dts/xll.rs) 和 [frame.rs](../crates/luma-codec/src/dts/xll/frame.rs) 按 §8 解析公共头、最多 3 个同格式的层级声道集（每集最多 8 声道）、NAVI 和分段 CRC。支持扬声器一一映射、定长与 Rice/混合 Rice 编码、预测、成对去相关和声道置换。存储位深为 16、20 或 24 位，PCM 位深可更低。
- [synthesis.rs](../crates/luma-codec/src/dts/xll/synthesis.rs) 在 Band 0 为残差标志为 0 的声道叠加[定点 Core](../crates/luma-codec/src/dts/core_fixed.rs)，标志为 1 的声道直接编码。Band 1 独立滤波。各频带拼接固定或可变低位、调整位宽并还原层级下混，再用历史样本合成双频带。192 kHz 帧的每带 1,024 点合成每声道 2,048 点。原生 `decode_i32` 输出与 `pcm_s32le` 一致的左对齐整数，`f32` 由该整数除以 2³¹ 得到。
- 有 Core 时按 ExSS 的同步偏移和初始延迟重组 PBR，每包输出一帧。未取得首个完整 XLL 帧时输出 Core，已有 XLL 参数时用 Core 恢复，冷启动的多集残差首帧也按恢复帧处理。reset 清除缓存和滤波历史，已识别分包的流从头预解码以精确定位。恢复期不保证还原编码前的原始 PCM。
- XLL 段尾允许 2 字节 trailer 与最多 3 字节 dword 对齐填充，内容不要求为零（与 FFmpeg `dca_xll.c` 的处理一致）；更长尾部扩展数据报 `UnsupportedFeature`。
- 无 Core 的 XLL 要求每包一帧完整的直接编码数据。暂不支持四频带、定点 LFF=1、自定义扬声器映射、替换集、不同步的 Core 和 XLL 或 DTS:X 对象扩展。仅 Core 的 M4 浮点路径保持不变。

#### 3.3.4 DTS-UHD Profile 2 的 ACE 解码

当前入口要求单音轨 `dtsx` + `udts`、单呈现、`channel_mask=0x3f`、48 kHz、每包 1,024 点。仅处理完整声道混音的单个 0x01 音频块和组合码 2。分配模型 0–5 全部接通：模型 3、5 按 TS 103 491 表 9-52/9-63..9-69 实现（模型 3 的 `compute_unmasked_levels` 规范只调用不定义，沿用现有 21 带经验斜率），22 带模式只对不走掩蔽估计的模型 1/4/5 开放，模型 0/2/3 与 22 带组合仍报 `UnsupportedFeature`。Profile 3（`dtsy`）及其他未定义 Profile 在进入 Profile 2 约束前就返回明确错误；44.1 kHz 与非 1,024 帧长同样报错。DTS-HD MA 的 XLL、蓝光 DTS:X 扩展和空间对象渲染属于其他路径。

1. **FTOC 与 ACE 头**　按 TS 103 491 V1.2.1 §6.4 读取同步帧配置、CRC、元数据和音频长度。非同步帧继承音频块 ID。按 §§9.3–9.6 定界各流，实测同步位后没有额外保留位，集数量和 ID 采用带转义的 VLC。先按各流字节数定位尾部，再校验填充长度。所有流的位读取器独立限长。
2. **预测和预算**　读取 LTS 启用位，绝对滞后量为 `ReadUniform(1020)+3`，预测时复用位为 1 表示沿用系数。按 §9.9 的时间和频率预测恢复 Q10 频带能量，再读块数、立体声标志、分配和两轮精化。样本中的 31,194 个非 LFE 流分别使用模型 0、1、2、4 共 30,127、916、141、10 次。实测绝对斜率有 21 种，预测增量使用一元码。M/S 单向量频带数的取值包含两个端点。
3. **谱线与合成**　按 §§9.10.2–9.10.8 进行逐带预算结转、左右或中侧重建、递归分裂、金字塔向量解码、稀疏向量重整、谱孔和时间空洞填充。按频带进行 Haar 变换，使用 FFT 实现正交 DCT-IV 和重叠窗。每个主声道保留独立的五抽头 LTS 反馈和去加重历史。样本有 2,028 个短变换流，所有流均为低分辨率 VQ，SHF 均开启，短帧 THF 均开启。高分辨率分支只在阈值与分裂深度边界单测中验证，尚无本地整曲样本。
4. **低频**　按 §§9.7、9.11 处理绝对、预测、降分辨率和合成四种模式。每包 16 个低速采样经表 10-20 的对称 1,024 抽头 FIR 作 64 倍插值。保留前 7 个低速输入补偿与主声道之间的 448 点偏移。
5. **输出**　按 `FL FR FC LFE SL SR` 交错。主声道按 32,768 满幅换算，补偿折叠 MDCT 的极性。LFE 插值后已是线性电平。可选六声道统一预留 3.01 dB 余量。默认 Lo/Ro 两路各采用 `(本侧前置 + 0.7071 × 中置 + 0.7071 × 本侧环绕 + 0.3162 × LFE) / 3`。附录 F 要求立体声输出，具体 LFE 比例和固定余量是播放器的选择。保留非有限值检查和最终限幅。

**规范缺口与核对方式**　两个可用版本均未给出 §9.9.13.11 引用的完整掩蔽估算函数和 LFE 预测器量化表。当前以本地数据的双向频带包络差推导 21 带掩蔽斜率，以有符号对数面积比和二阶预测恢复 LFE。这些步骤经过行为对照，仍需更多独立向量确认。常量表 10-4、10-6 至 10-20 按公开规范整理。随机填充使用按时间戳和流索引初始化的确定性序列。

#### 3.3.5 DTS 帧头同步与分支探测伪代码

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DtsSyncKind {
    Core16Be,
    Core16Le,
    Core14Be,
    Core14Le,
    Exss,
    UhdSyncFrame,
    UhdNonSyncFrame,
}

pub fn probe_dts_sync(buf: &[u8]) -> Option<DtsSyncKind> {
    if buf.len() < 4 {
        return None;
    }
    let word = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]);
    match word {
        0x7FFE_8001 => Some(DtsSyncKind::Core16Be),
        0xFE7F_0180 => Some(DtsSyncKind::Core16Le),
        0x1FFF_E800 => Some(DtsSyncKind::Core14Be),
        0xFF1F_00E8 => Some(DtsSyncKind::Core14Le),
        0x6458_2025 => Some(DtsSyncKind::Exss),
        0x4041_1BF2 => Some(DtsSyncKind::UhdSyncFrame),
        0x71C4_42E8 => Some(DtsSyncKind::UhdNonSyncFrame),
        _ => None,
    }
}

/// 剥离 14-bit / 小端包装后解析 ETSI TS 102 114 Core Frame Header
pub fn parse_dts_core_header(br: &mut BitReader<'_>) -> Result<DtsCoreHeader, CodecError> {
    let sync = br.read_u32(32)?;
    if sync != 0x7FFE_8001 {
        return Err(CodecError::InvalidSync);
    }
    let normal_frame = br.read_bool()?;
    let deficit_samples = br.read_u32(5)? as u8 + 1;
    let crc_present = br.read_bool()?;
    let nblks = br.read_u32(7)? as u16 + 1; // 每帧样本数 = nblks * 32
    let frame_size = br.read_u32(14)? as usize + 1;
    if !(96..=16384).contains(&frame_size) {
        return Err(CodecError::InvalidData("dts core fsize out of range"));
    }
    let amode = br.read_u32(6)? as u8;
    let sfreq_idx = br.read_u32(4)? as u8;
    let rate_idx = br.read_u32(5)? as u8;
    let _fixed = br.read_bool()?;
    let dynf = br.read_bool()?;
    let timef = br.read_bool()?;
    let auxf = br.read_bool()?;
    let _hdcd = br.read_bool()?;
    let ext_audio_id = br.read_u32(3)? as u8;
    let ext_audio = br.read_bool()?;
    let aspf = br.read_bool()?;
    let lff = br.read_u32(2)? as u8;
    let hflag = br.read_bool()?;
    let hcrc = if crc_present { Some(br.read_u32(16)? as u16) } else { None };
    let perfect_reconstruction = br.read_bool()?;
    let vernum = br.read_u32(4)? as u8;
    let _chist = br.read_u32(2)?;
    let pcmr = br.read_u32(3)? as u8;
    let sumf = br.read_bool()?;
    let sums = br.read_bool()?;
    let dialnorm = br.read_u32(4)? as u8;
    Ok(DtsCoreHeader {
        normal_frame, deficit_samples, crc_present, nblks, frame_size,
        amode, sfreq_idx, rate_idx, dynf, timef, auxf, ext_audio_id, ext_audio,
        aspf, lff, hflag, hcrc, perfect_reconstruction, vernum, pcmr, sumf, sums, dialnorm,
    })
}
```

---

## 4. Crate 设计：`crates/luma-codec`

### 4.1 为什么独立为 `crates/luma-codec` 而不是并入 `luma-core`

- [`crates/luma-core/Cargo.toml`](../crates/luma-core/Cargo.toml) 定位为轻量业务逻辑库（歌单、歌词、队列、渐进缓冲），仅依赖 `csv`/`serde`/`roxmltree`/`url` 等基础包，全量测试 132 项可在数秒内跑完。
- 音视频编解码器包含大量静态 Huffman/VQ/窗函数查找表（数百 KiB 代码段）和计算密集型 DSP 单元测试。独立为 `crates/luma-codec` 可以：
  1. 保持 `luma-core` 的编译速度与零 DSP 耦合；
  2. 独立提供 feature 开关（`ac4`、`dts-core`、`dts-xll`、`dts-uhd`、`binaural`、`simd`）；
  3. 与 `luma-core` 平级交叉编译到 Windows/macOS/Linux/Android/iOS；
  4. 独立对接 `cargo-fuzz` 与离线合规测试向量。
- **工程配套登记项**
  - [`Cargo.toml`](../Cargo.toml) `[workspace] members` & `default-members` 加入 `"crates/luma-codec"`，`[dependencies]` 加入 `luma-codec = { path = "crates/luma-codec" }`；
  - [`tools/notices.py`](../tools/notices.py) L19 `FIRST_PARTY` 登记 `"luma-codec": "crates/luma-codec/Cargo.toml"`（许可固定为 `GPL-3.0-only`）；
  - [`tools/package.py`](../tools/package.py) 登记 `crates/luma-codec` 的源文件、集成测试和第三方许可文件。
- **离线 Cargo 依赖约束**：`crates/luma-codec` 尽量**零新增外部 crate**；若需要 FFT（加速 QMF/MDCT），直接复用当前离线缓存中已有的 `rustfft = "6"`（[`Cargo.lock`](../Cargo.lock) 已锁定 `rustfft 6.4.1`，MIT/Apache-2.0）。

### 4.2 模块划分

| 模块 | 当前职责 |
| --- | --- |
| [lib.rs](../crates/luma-codec/src/lib.rs)、`error.rs`、`bitstream.rs`、`crc.rs` | 公共接口、错误类型、MSB 位读取、CRC |
| `container/{boxes,mp4,sample_table,fragments}.rs` | 受限索引、完整文件与前置索引的渐进读取 |
| `probe.rs`、`report.rs`、`bin/luma-probe.rs` | MP4 和裸流检查、报告和命令行入口 |
| [source.rs](../crates/luma-codec/src/source.rs) | `PcmStream` 的格式分派、跨帧迭代、预热、定位与错误传播 |
| `ac4/{sync,dsi,toc,groups,selection,fs}.rs` | 同步、配置、呈现和子流定位 |
| [ac4/decoder.rs](../crates/luma-codec/src/ac4/decoder.rs)、`asf/`、`sap.rs`、`swb.rs`、`huffman.rs`、`tables.rs` | `Ac4Decoder`、谱线重建、多声道矩阵和码表 |
| `ac4/{imdct,qmf,qmf_window,compand}.rs`、[aspx.rs](../crates/luma-codec/src/ac4/aspx.rs) 及其子模块 | 长短窗合成、QMF、反压扩和高频重建 |
| `ac4/acpl.rs` 及其子模块、`ac4/{downmix,resample}.rs` | A-CPL、呈现下混、连续重采样 |
| `source/raw_dts.rs`、`probe/wave.rs` | 裸流与 DTS-WAV 的帧索引、渐进读取和定位 |
| `dts/{core,core_layout,core_lfe,huffman,core_tables,qmf}.rs` 及配套表 | Core 反量化、预测、滤波与混音 |
| `dts/{exss,xxch,x96,xbr,xll,xll_entropy,xll_predict,core_fixed,core_fixed_tables,dmix}.rs`、`dts/xll/` | DTS-HD 资产定位、扩展、定点 Core 与 XLL 重构 |
| `dts/{sync,dsi,uhd,ace_header,ace_bits}.rs` | DTS 同步和配置、DTS-UHD 导航、ACE 头与位读取 |
| [dts/decoder.rs](../crates/luma-codec/src/dts/decoder.rs)、`ace.rs`、`norm.rs`、`alloc.rs`、`bands.rs` | 逐流状态、预算、频带、声道映射与下混 |
| `dts/{vq,vq_tables,transform,lts,lfe,lfe_filter}.rs` | 向量反量化、合成、历史滤波和低频插值 |
| `src/probe_tests/{ac4_pcm,dts_pcm}.rs`、`ac4/synthetic.rs`、`tests/{ac4_local,ac4_regression,ac4_ts,dts_local}.rs` | 合成 MP4 和可选私有向量回归 |

变换复用离线锁定的 `rustfft 6.4.1`。既有 ASF Huffman、部分频带和噪声表、QMF 系数及部分 A-SPX 表取自 MIT 许可的 OxideAV/oxideav-ac4 0.0.11，保留[完整许可](../crates/luma-codec/LICENSE-oxideav-ac4.txt)，由 [notices.py](../tools/notices.py) 写入发行声明。本轮新增频带、SAP 与 A-CPL 参数按规范整理，A-CPL 码字来自 [ETSI 规范电子附件](https://www.etsi.org/deliver/etsi_ts/103100_103199/10319001/01.04.01_60/ts_10319001v010401p0.zip)。无需安装 `oxideav-core`，构建也不会读取 `checks/tmp/ref-ac4`。

### 4.3 公开 Rust API 设计

```rust
use std::io::{Read, Seek};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecKind {
    Ac4,
    DtsCore,
    DtsHd,       // Core + ExSS (XCh/X96/XXCh/XLL)
    DtsLossless, // DTS-HD MA，含带 Core 的 XLL 和纯 XLL
    DtsUhd,      // ETSI TS 103 491 (dtsx)
    DtsExpress,  // DTS-HD LBR (dtse)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputMode {
    /// 固定输出立体声 2.0（桌面耳机/音箱默认，保证 Audio Buffer 声道恒定）
    StereoDownmix,
    /// 面向 Atmos A-JOC / DTS:X 的 QMF 域双耳空间渲染（输出 2.0）
    BinauralHeadphone,
    /// 多声道直通（5.1 / 7.1，需输出设备支持）
    MultichannelPassthrough,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodeConfig {
    pub output_mode: OutputMode,
    /// 首选 Presentation ID（None 表示自动选择主音乐 presentation）
    pub preferred_presentation: Option<u16>,
    /// 严格校验 CRC（损坏帧返回错误而非静默跳过）
    pub strict_crc: bool,
    /// 单帧最大允许分配字节（默认 4 MiB，防畸形码流 OOM）
    pub max_packet_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamInfo {
    pub codec: CodecKind,
    pub sample_rate: u32,
    pub output_channels: u16,
    pub source_channels: u16,
    pub duration: Option<Duration>,
    /// 解码器启动延迟样本数（用于 gapless / elst 精确裁剪）
    pub encoder_delay_samples: u32,
    /// 供 UI「当前播放」显示的详细编码标签（如 "AC-4 · 5.1+JOC" / "DTS-HD MA"）
    pub profile_label: String,
}

/// 单个容器访问单元（由 Demuxer 产出，复用内部缓冲避免反复堆分配）
pub struct Packet<'a> {
    pub data: &'a [u8],
    pub pts_samples: u64,
    pub duration_samples: u32,
    pub is_keyframe: bool,
}

/// 复用式交错 f32 PCM 输出帧
#[derive(Default)]
pub struct PcmBuffer {
    pub samples: Vec<f32>, // 长度始终为 frames * channels
    pub sample_rate: u32,
    pub channels: u16,
}

/// 所有底层解码器实现的统一 trait
pub trait AudioDecoder: Send {
    fn codec(&self) -> CodecKind;
    fn sample_rate(&self) -> u32;
    fn channels(&self) -> u16;
    /// DTS-UHD 需预读一包，首包无输出，末包由 flush 提交。
    fn needs_lookahead(&self) -> bool { false }
    fn flush(&mut self, _out: &mut PcmBuffer) -> Result<(), CodecError> { Ok(()) }
    /// 解码一个访问单元，将交错 f32 PCM 追加写入 `out`（调用前由调用方 clear）
    fn decode_packet(&mut self, packet: &Packet<'_>, out: &mut PcmBuffer) -> Result<(), CodecError>;
    /// Seek 或遇到不连续时清空滤波组/MDCT/预测器历史状态
    fn reset(&mut self);
}

/// 统一容器+解码流，直接向上层提供逐样本与 seek 能力（由 app 侧薄封装为 rodio::Source）
pub struct PcmStream<R: Read + Seek> { /* demuxer + Box<dyn AudioDecoder> + PcmBuffer + cursor */ }

impl<R: Read + Seek> PcmStream<R> {
    /// 快速探测并打开受支持的 AC-4/DTS 流；若非本 crate 负责的格式，返回 `Err(CodecError::UnsupportedFormat)`，
    /// 调用方可 rewind 后回退给 `rodio::Decoder`（Symphonia）。
    pub fn open(reader: R, byte_len: Option<u64>, config: DecodeConfig) -> Result<Self, CodecError>;
    /// byte_len 为最终长度，未知传 None。尾置索引返回 NeedCompleteStream。
    pub fn open_progressive(reader: R, byte_len: Option<u64>, config: DecodeConfig) -> Result<Self, CodecError>;
    pub fn info(&self) -> &StreamInfo;
    pub fn total_duration(&self) -> Option<Duration>;
    pub fn try_seek(&mut self, pos: Duration) -> Result<(), CodecError>;
}

impl<R: Read + Seek> Iterator for PcmStream<R> {
    type Item = f32;
    fn next(&mut self) -> Option<f32> { /* 从 PcmBuffer 吐出样本，耗尽时自动拉下一包解码 */ todo!() }
}
```

### 4.4 错误类型设计（`error.rs`）

```rust
#[derive(Debug)]
pub enum CodecError {
    /// 非 AC-4/DTS 格式（如 FLAC/AAC/MP3），提示上层回退 Symphonia
    UnsupportedFormat,
    /// 容器声明了 CENC/DRM 保护（enca/sinf/pssh），拒绝解码
    EncryptedStream,
    /// 需要更多字节（如 non-fast-start MP4 的 moov 位于尾部，上层可 wait_finished 后重试）
    NeedCompleteStream,
    /// 当前包或位字段尚缺数据
    NeedMoreData,
    /// 同步字无效或丢失
    InvalidSync,
    /// 码流语法/范围非法（含静态定位描述，不泄露敏感信息）
    InvalidData(&'static str),
    /// CRC-16 校验失败
    ChecksumMismatch,
    /// 遇到尚未实现的规范子特性（如早期版本尚未覆盖的离散对象/Profile）
    UnsupportedFeature(std::borrow::Cow<'static, str>),
    /// Seek 失败（越界或源不可寻址）
    SeekFailed(&'static str),
    /// 底层 Read/Seek I/O 错误（含 progressive::Reader 的中断/超时/传输失败）
    Io(std::io::Error),
}
```

> **错误隔离原则**：与 [`src/audio.rs`](../src/audio.rs) 现有逻辑对齐——单帧遇到轻微 `InvalidData`/`ChecksumMismatch` 时（`strict_crc = false`），允许按帧丢弃并输出静音或跳至下一同步帧，避免单比特抖动中断整首播放；但 `Io` 错误（网络中断/取消）必须立即终止并冒泡，防止被误判为正常 EOF（对应 [`src/audio.rs`](../src/audio.rs) L1205–L1208 注释）。

### 4.5 内存、线程模型与可选 SIMD 优化

- **线程模型**：解码器自身为**纯单线程、无锁状态机**（仅要求 `Send`，不自建后台线程）。运行时直接复用 Luma 现有线程架构：
  - 本地文件：运行在 `Luma audio` 工作线程（[`src/audio.rs`](../src/audio.rs) L257）；
  - 在线渐进流：运行在 `Luma stream decoder` 作用域生产者线程（[`src/audio.rs`](../src/audio.rs) L1085），与 `Render` 实时音频回调通过现有的原子环形 `Buffer` 完全解耦。
- **内存复用**　索引只构建一次，压缩包和输出 PCM 在帧间复用。FFT 计划和码表按需初始化后共享，重叠窗、QMF 历史及预测器按流持有。TOC、窗组、频谱和 A-SPX 包络仍有逐帧分配。
- **安全上限校验**：
  - `moov` 大小上限 32 MiB（对齐 [`src/transcode.rs`](../src/transcode.rs) L121）；
  - `stsz`/`stco` 项数上限 `2_000_000`（足以覆盖 >10 小时 48 kHz 音频，防止恶意样本表耗尽内存）；
  - 采样率严格限制在 `1_000..=768_000` Hz、输出声道数 `1..=32`（对齐 [`src/audio.rs`](../src/audio.rs) L988）。
- **SIMD 与性能预算**：
  - 以 48 kHz 实时播放计，每帧（1024 样本 = 21.3 ms）解码预算应控制在 **< 1.5 ms**（CPU 占用 < 7%，避免挤占 egui 240 Hz 软件玻璃渲染）。
  - 首版采用**可自动向量化的标量 Rust**（连续 slice、固定长度数组循环、用 `rustfft` 计算 QMF/MDCT 核心变换），即可轻松达标（纯 Rust 32/64 通道 QMF 单帧通常 < 0.2 ms）。
  - 仅在 profiling 证实瓶颈（例如高通道数 A-JOC 复数矩阵乘或 192 kHz XLL）时，再通过可选 `simd` feature 引入受控的 `std::arch::x86_64`（AVX2/SSE4.1，运行时 `is_x86_feature_detected!` 分发）并保留标量回退。

---

## 5. 与 Luma 音频管线的集成方案

### 5.1 集成路线对比：扩展 Symphonia vs 在 `rodio` 前加统一包装层

| 维度 | 方案 A：扩展 Symphonia（自定义 `FormatReader` + `Codec`） | 方案 B（推荐）：在 `src/audio.rs` 增加薄包装枚举 `MediaDecoder<R>` |
| :--- | :--- | :--- |
| 与 `rodio 0.21.1` 耦合度 | `rodio` 在 `rodio-0.21.1/src/decoder/symphonia.rs` L76、L99 **硬编码**调用 `symphonia::default::get_probe()` 与 `get_codecs()`，不对外暴露自定义 `Probe`/`CodecRegistry`，必须 fork `rodio` 或绕开 `rodio::Decoder` | **零 fork `rodio`、零改 `symphonia`**，保留现有所有 FLAC/MP3/AAC/Vorbis/WAV 零改动路径 |
| MP4 容器控制力 | 需修改 `symphonia-format-isomp4` 的 `StsdAtom` 枚举与全局 `CODEC_TYPE_*` | 自研索引已支持 `dac4`/`ddts`/`udts`，AC-4 可从同步帧预热并精确定位。`elst` 裁剪待实现 |
| 错误信息与状态机掌控 | Symphonia 错误会被 `rodio` 压缩为 `DecoderError::UnrecognizedFormat` | `CodecError` 可直接向 UI 输出精确提示（如加密拒绝、CRC 异常、Profile 信息） |
| 实施改动量 | 高（需维护第三方 fork，破坏 `tools/notices.py` 源校验） | **极低**（仅替换 `src/audio.rs` 内 `Decoder<R>` 为 `MediaDecoder<R>`，外加 3 处短体探针） |

**决策**：采用 **方案 B**。

### 5.2 统一解码器适配层

[`MediaDecoder<R>`](../src/audio.rs) 包含 `Rodio(Decoder<R>)` 和 `Luma(LumaRodioSource<R>)` 两个分支，统一实现 `Iterator<Item = f32>` 和 `rodio::Source`。后者将声道数、采样率、总时长和 `try_seek` 转发给 `PcmStream`。`check_decode()` 在缓冲填充和切换验证后提取底层解码错误，避免将失败报告成正常 EOF。

### 5.3 接线点

| 入口 | 行为 |
| --- | --- |
| `open_file`、`stream_track`、`CachedDecoder` | 按内容尝试 Luma。文件副本共用位置，回退前显式 rewind。支持的 AC-4 与 DTS 家族直接进入缓存，不启动 ffprobe/ffmpeg。 |
| `open_stream`、`prepare_stream` | 使用独立游标按内容探测，扩展名只作提示。仅 `UnsupportedFormat` 交给 Rodio，`NeedCompleteStream` 等待完成并重试。 |
| `play_progressive`、`verify_replacement_core` | 沿用 40 ms 预热、目标位置试解、生产者线程、10 ms 分批发布和已有的音频格式校验。 |
| `qq_stream::{pump_native,pump}`、`provider` | 短体统一调用 `audio::probe_complete_stream`，以独立游标检查 AC-4/DTS 帧头或试解普通格式。 |
| `qq_phone_stream::compatibility` | `3000` 和 `4000` 均直接选择。`4100/4200/4300` 仍保留前置降级。 |

### 5.4 渐进读取与 seek

- **裸流和 DTS-WAV**　完整文件按声明的物理帧长预建索引，渐进流按需追加并在 EOF 确定时长。Core 与随后的 ExSS 共用时间戳。定位预留四帧再回找同步点。X96 每秒记录一个噪声种子，环形缓存最多 4,096 条，未命中时可能从头回放。
- **前置索引**　`open_progressive` 只读到第一个 `mdat` 头，不请求文件尾。已知总长度及未知长度均可用。尾置 `moov`、分片或需要后续 `mdat` 的索引等待 `reader.wait_finished()` 后再按完整文件打开。读取与等待沿用取消信号。
- **定位**　按轨道时间戳换算出目标 PCM 采样，二分定位访问单元。AC-4 根据 `d_ctrl`、PCM 对齐、滤波历史和每包核心帧数计算预滚量，再找不晚于该位置的同步帧。DTS-UHD 找到不晚于目标的同步点，并在可用时多预热前一组以还原重叠和长时预测历史。重置滤波器和预测器，延迟到下次读时解码，丢弃目标之前的整帧和帧内偏移。时长按容器采样表计算，尚未应用非零 `elst` 编辑或额外的无缝裁剪。
- **一帧延迟**　`PcmStream` 保存待输出的包索引。DTS-UHD 第一次解码只填入历史，解到第 T+1 包时把 PCM 归到第 T 包，按 T 的 PTS 计算帧内丢弃量。EOF 时用零延伸完成末包一次，重新定位会清空待输出状态。AC-4 仍逐包即时输出。
- **稳定输出**　按各包声明核对 PCM 长度、声道和采样率。AC-4 按帧率与相位确定包长，QQ 4000 每声道 2,048 点，广播样本 1,601 或 1,602 点。DTS-UHD 每声道 1,024 点。这些实测配置默认输出 48 kHz 立体声。Core 和 XLL 使用码流采样率与实际帧长。

---

## 6. 分阶段里程碑与测试矩阵

### 6.1 里程碑路线图（M0–M6）

| 里程碑 | 核心交付物 | 输入 → 输出 | 可量化验收标准 |
| :--- | :--- | :--- | :--- |
| **M0 已完成本机向量测绘** | MP4 / 裸流探针及合成测试 | AC-4 IMS 与 DTS-UHD Profile 2 | 本机两个独立 MP4 向量已逐帧检查。更多曲目和上游档位记录仍需补充。 |
| **M1 已完成** | `MediaDecoder`、统一短体探针、渐进索引、错误传播、发行声明 | 原有 Rodio 路径与 Luma 路径 | 已验证前置索引起播、尾置索引重试、40 ms 预热、seek 和替换验证。 |
| **M2 声道式至 5.1** | ASF、SAP、IMDCT/OLA、反压扩、QMF、A-SPX、A-CPL、重采样 | 帧率索引 0–13，44.1/48/96/192 kHz，立体声下混或原生声道 | 覆盖范围见 §3.2.3。A-CPL 仅合成验证，尚缺 SSF、裸流播放与权威参考 PCM 对照。 |
| **M3 部分完成** | 选择单一声道式呈现，支持 QQ `4000` IMS | 声道式至 5.1，IMS 直接输出立体声 | 暂无 A-JOC 对象重建、HRTF 双耳渲染或在线真机播放验收。 |
| **M4 已接线，合成向量达标** | `DtsCoreDecoder`、ExSS、XCh、XXCh、X96、XBR | 14/16 位大小端裸流、DTS-WAV、`dtsc` / `dtsh` 以及带兼容层的 `dtsl`，立体声或多声道 | 24 个输入逐样本通过，5.1 Core 的两组 RMS 误差为 −165.92 / −101.36 dBFS，目标 ≤ −72 dBFS。X96 在 47–48 kHz 有可测能量。本地输入打开后连续播放测得零堆重分配。未测公开实流。 |
| **M5 声道式合成向量达标，公开样本逐样本一致** | `DtsXllDecoder`、定点残差、1–3 个声道集、Band 0/1、低位与 PBR | 裸流、`dtsl` 和 `dtsh`，已测 16/20/24 位、48/96/192 kHz、最多 10 声道 | 原有 15 组和新增 32 组合计 2,568,192 个声道采样值与本机 FFmpeg 一致，最大误差 0 LSB。另用 4 个公开 DTS-HD MA 样本（5.1/24/48、5.1/16/48、5.0/24/96、7.1/24/48）逐样本 0 LSB 验证，未测商业 MA 音轨。 |
| **M6 部分完成** | DTS-UHD Profile 2，已接通 QQ `3000`；分配模型 0–5、Profile 3 识别、22 带守卫调整 | 48 kHz 声道式 5.1，输出立体声或六声道 | 单曲完整解码与渐进切换已验证，模型 3/5 与 22 带模型 1/4/5 有合成单测；未覆盖 Profile 3 解码、对象、双耳渲染、22 带真实样本或真实在线设备。 |

### 6.2 测试向量存放规范与获取方式

#### DTS 本机回归记录

`checks/tmp/vectors/dts/manifest.json` 与 `xll-manifest.json` 保存字节数、SHA-256 前 16 位、采样率、声道和帧数。下列输入均为本地生成的非音乐测试信号，包含同一音频的不同封装。未下载或验证公开 DTS/MA 音频。参考由本机 FFmpeg `dca` 生成，按原生采样率和原生声道顺序逐样本比较，不平移、裁剪或调整增益。峰值差为归一化 PCM 绝对值。完整结果在本机 `checks/tmp/dtscore-report.md`。

| 代表输入 | 秒 | RMS 误差 dBFS | 最大绝对误差 | SNR dB |
| --- | ---: | ---: | ---: | ---: |
| 48 kHz 5.1 Core NPR，16 位源 | 8.000 | −165.916 | 5.9605e−8 | 134.960 |
| 48 kHz 5.1 Core PR，24 位源，含 dtsc 封装 | 8.000 | −101.361 | 6.8106e−5 | 70.386 |
| 48 kHz 6.1 XCh，24 位源 | 8.000 | −100.562 | 7.8889e−5 | 70.369 |
| 48 kHz 7.1 XXCh，含 ExSS 和 dtsh | 0.682667 | −102.563 | 6.1025e−5 | 74.296 |
| 48 kHz 5.1 XBR | 0.682667 | −101.276 | 6.9318e−5 | 70.374 |
| 96 kHz 5.1 X96，帧内及 ExSS | 2.048 | −164.986 | 5.2154e−8 | 134.717 |
| XLL 单集直接编码，11 个裸流、3 个 dtsl 和 1 个 dtsh | 各 0.128 | −∞ | 0 | +∞ |
| XLL 补充测试，32 个裸流，含 Core 残差、层级下混、192 kHz、可伸缩低位与 PBR | 各 0.128 | −∞ | 0 | +∞ |
| 公开 DTS-HD MA 样本 4 个：5.1/24/48、5.1/16/48、5.0/24/96、7.1/24/48 | 35.072、80.384、9.365、10.304 | −∞ | 0 | +∞ |

- 24 个 M4 输入共 4,918 帧，269 个定位点与连续解码完全一致。PR 滤波器匹配分析/合成的冲激重构误差小于 `1e-5`。96 kHz 输出按 1,024 点 Hann 窗积分，5.1 的 47–48 kHz 频段测得 −44.608 dBFS，2.0 为 −43.258 dBFS，和参考一致。该测量验证高频信号保留，未测整段通带平坦度。
- 常用 LFF=2 的 64 倍插值在主矩阵中通过。另做的 LFF=1 极端低频压力测试与本机 FFmpeg 的默认 SIMD 路径有差异，禁用该参考的 CPU 优化后相同。
- 独立的分配计数程序在 `PcmStream` 打开后至 EOF 记录调用。39 个内存输入分别测普通与渐进读取、下混与原生声道，共 156 次，都没有堆分配或重分配。测试不含打开阶段、宿主播放队列或底层网络。超出预留空间的长渐进流或更大包仍可触发扩容。
- 设置 `LUMA_DTS_CORE_INPUT` 与 `LUMA_DTS_CORE_REF`（同层原生交错 `f32le`），运行 `cargo test --offline --release -p luma-codec --test dts_core_local -- --ignored --nocapture`。MA 兼容层比较时，参考也须只解兼容层。
- 设置 `LUMA_DTS_XLL_DIR` 指向合成输入目录，每个 `xll-*.dts` 或 `xll-*.mp4` 文件名后追加 `.s32` 和 `.f32` 存放参考。运行 `cargo test --offline --release -p luma-codec --test xll_local -- --ignored --nocapture`。除普通和渐进读取外，裸流还直接检查整数接口。原有 15 组和新增 32 组分别指定 `checks/tmp/vectors/dts` 与其 `m5` 子目录。新增清单为 `m5/xll-manifest.json`，逐组结果见 `checks/tmp/m5-report.md`。

#### 存放规则与后续测试计划

> **仓库打包硬约束**：[`tools/package.py`](../tools/package.py) L92–L97 的 `PRIVATE_EXTENSIONS` 明确禁止在 Git 仓库中提交 `.mp4`、`.m4a`、`.dts`、`.ac3`、`.eac3`、`.wav`、`.flac` 等二进制音频文件，否则发布构建会直接失败。

因此测试向量严格分为三层：

1. **仓内离线单元测试（默认 `cargo test --offline` 必跑）**：
   - 纯 Rust 代码构造的微型合成码流（沿用 [`src/provider_progress_tests.rs`](../src/provider_progress_tests.rs) L417 与 [`src/qq_stream.rs`](../src/qq_stream.rs) L780 的做法）：最小 `ftyp+moov+stsd(dac4/ddts/udts)+mdat`、合法/损坏 `0xAC40`/`0xAC41` 帧、DTS 14-bit/16-bit 帧头、CRC 黄金向量、QMF/IMDCT 冲激与完美重构测试（PR 误差 < `1e-5`）、XLL 定点预测与 Rice 编解码闭环测试。
2. **本机隔离语料库（`checks/codec-vectors/`，已被 `PRIVATE_DIRS` 与 `.gitignore` 忽略）**：
   - 存放本机合法获取的真实测试样本与离线参考 WAV/SHA-256 基准清单（`manifest.json`）：
     - 公开标准参考样本：ETSI / Dolby 官方开发者公开测试流（如 [Dolby AC-4 Test Streams](https://ott.dolby.com/) / DASH-IF 公开测试流）、开源编解码器社区（如 FFmpeg FATE 公开 DTS 测试向量，仅取样本文件与校验哈希）；
     - 本机实测 QQ 样本：通过 Luma 已有的「下载当前歌曲」功能保存自己账号有权播放的 `4000` 与 `3000` 解密 `.mp4` 至 `checks/codec-vectors/local/`（绝不入库）。
   - 批量探测用 `LUMA_CODEC_VECTORS_DIR`。整曲 PCM 回归用 `LUMA_AC4_INPUT` / `LUMA_DTS_INPUT` 和对应的 WAV 变量，见 §2.2。
3. **回归与模糊测试矩阵**：
   - **正确性回归**：每阶段对照参考 PCM 断言 `max_abs_err`、`rms_db`、`snr_db`、精确样本总数；
   - **流式/边界回归**：模拟 `progressive::Reader` 按 137 字节随机分片喂入、中途断网（确认返回传输错误而非提前 EOF）、播中取消（确认 < 50 ms 退出）、连续 50 次随机 seek；
   - **安全模糊测试**：对 `Mp4Demuxer`、`Ac4Decoder`、`DtsDecoder` 施加截断、位翻转、超大 `frame_size`/`n_presentations`/`sample_count`、递归畸形 box 注入，确保全路径返回 `Err` 且无 panic、无内存暴涨。

---

## 7. 开源实现调研、许可证合规与红线

### 7.1 相关开源实现调研汇总

| 项目 | 链接 | 语言与覆盖范围 | 许可证 | 状态与参考价值 |
| :--- | :--- | :--- | :--- | :--- |
| **FFmpeg（上游）** | [trac.ffmpeg.org/ticket/8349](https://trac.ffmpeg.org/ticket/8349)<br>[git.ffmpeg.org/ffmpeg.git](https://git.ffmpeg.org/ffmpeg.git) | C；**AC-4**：上游长期无官方内置解码器（ticket #8349 / #10450 悬而未决）；**DCA (`libavcodec/dca*`)**：完整支持 DTS Core、XCh、X96、XXCh、LBR、XLL（DTS-HD MA）及部分 DTS:X 高度床层，但不渲染专有 MDA 动态对象 | 核心为 **LGPL-2.1-or-later**（部分可选模块 GPL-2.0+） | **参考思路**：DCA 定点/浮点架构与测试向量极有参考价值；但 AC-4 上游缺失，不能指望直接套用上游 FFmpeg |
| **librempeg (`ac4dec.c`)** | [github.com/librempeg/librempeg](https://github.com/librempeg/librempeg) | C；Paul B. Mahol 维护的 FFmpeg 分支，内置原生 `libavcodec/ac4dec.c`，支持 MP4/TS/裸流 AC-4 解码，持续维护中 | **GPL-3.0**（仓库内另含部分 AGPL 组件，需按文件核对） | **高度警惕**：不可直接搬运代码（除 Clean-Room 原则外，还需防误触仓库内 AGPL 文件）；仅用于核对 ETSI 规范歧义点的行为验证 |
| **OxideAV (`oxideav-ac4`)** | [github.com/OxideAV/oxideav-ac4](https://github.com/OxideAV/oxideav-ac4) | **纯 Rust**（Karpelès Lab Inc.）；覆盖多 presentation、ASF/SSF、A-SPX、A-CPL、A-JOC 与 EMDF 元数据 | **MIT** | **重点关注**：MIT 与 Luma `GPL-3.0-only` 兼容；既可作为纯 Rust 架构与边界条件交叉对照，也是“自研遇阻时的纯 Rust 备选参考”（但若直接引入或派生，必须完整履行归属声明并在 `THIRD_PARTY_NOTICES.txt` 登记） |
| **libdca** | [videolan.org/developers/libdca.html](https://www.videolan.org/developers/libdca.html) | C；仅支持传统 DTS Core 5.1/6.1，无 DTS-HD MA / XLL / DTS:X | **GPL-2.0-or-later** | 已过时（已被 `libdcadec` 与 FFmpeg 原生 `dca` 取代）；不建议作为主要参考 |
| **libdcadec** | [github.com/foo86/dcadec](https://github.com/foo86/dcadec) | C；DTS Core + XCh/X96/XXCh + XLL（无损），后已合并入 FFmpeg `libavcodec/dca*` | **LGPL-2.1-or-later** | 结构清晰、规范条款注释详尽，适合作为对照 ETSI TS 102 114 理解 XLL 定点算法的辅助资料 |
| **Symphonia** | [github.com/pdeljanov/Symphonia](https://github.com/pdeljanov/Symphonia) | 纯 Rust；Luma 当前已使用 `0.5.5`；截至调研时无官方 DTS/DCA 或 AC-4 解码器 PR/实现 | **MPL-2.0** | 与 `GPL-3.0-only` 兼容（[`tools/notices.py`](../tools/notices.py) L247 已打包 MPL-2.0 全文）；继续负责传统格式 |
| **rodio** | [github.com/RustAudio/rodio](https://github.com/RustAudio/rodio) | 纯 Rust；Luma 当前已使用 `0.21.1` | **MIT OR Apache-2.0** | 与 `GPL-3.0-only` 兼容；继续承担音频输出/混音 |

### 7.2 Luma 许可证兼容矩阵与“禁止直接搬运”红线

Luma Music 自身声明为 **`GPL-3.0-only`**（见 [`Cargo.toml`](../Cargo.toml) L5、[`LICENSE`](../LICENSE)、[`tools/notices.py`](../tools/notices.py) L114），并依赖 `GPL-3.0-or-later` 的 `qqmusic-api`（[`docs/qm-api-notices.md`](../docs/qm-api-notices.md)）与 `GPL-3.0-only` 的 `miuix`。

| 外部项目许可证 | 能否链接/合入 `GPL-3.0-only`？ | 在 `crates/luma-codec` 中的工程规则 |
| :--- | :---: | :--- |
| MIT / BSD / Apache-2.0 / ISC | 兼容 | 依赖 crate 在 `Cargo.lock` 中锁定。复用或派生的代码与数据表保留原版权和许可全文，并由 `tools/notices.py` 纳入 `THIRD_PARTY_NOTICES.txt` |
| MPL-2.0 | 兼容（文件级弱著佐权） | 同上；修改原 MPL-2.0 文件须保持该文件 MPL-2.0 并公开修改 |
| LGPL-2.1-or-later / GPL-2.0-or-later / GPL-3.0-or-later | 兼容（可单向升级至 GPL-3.0） | **严禁直接逐行复制/翻译 C 代码并冒充纯原创**；若确实参考衍生，必须仿照 [`docs/qm-api-notices.md`](../docs/qm-api-notices.md) 明确记录上游提交、版权人与改动清单，且优先坚持 Clean-Room 按 ETSI 规范编写 |
| **GPL-2.0-only** | **不兼容（禁止）** | 绝对禁止复制、翻译或链接 |
| **AGPL-3.0（仅单向受限）** | **高风险 / 默认禁止** | 禁止从含 AGPL 声明的文件（如 `librempeg` 中部分模块）复制任何代码，避免将桌面端整体拖入 AGPL 义务 |
| 闭源 SDK / 反编译代码（Dolby/DTS 官方二进制逆向） | **绝对禁止** | 严禁对任何闭源 DLL/APK/SO 反编译提取表或算法；所有常量表与语法必须追溯至公开 ETSI 规范或合规开源文档 |

### 7.3 专利与商标合规提示

- **标准必要专利（SEP）**：ETSI TS 103 190（Dolby AC-4）、ETSI TS 102 114（DTS/DTS-HD）与 ETSI TS 103 491（DTS-UHD）均涉及 Dolby Laboratories 与 Xperi/DTS 持有的编解码专利。纯 Rust 源码实现公开标准本身在技术上可行，但**分发预编译二进制**在不同司法管辖区可能涉及专利许可风险（与开源社区分发 H.264/HEVC/AAC/AC-3 解码器同类）。项目文档与发布页应明确声明“仅实现公开 ETSI 技术规范，不包含任何官方认证标志”，并且不使用 Dolby Atmos / DTS:X 注册商标作为产品背书。

---

## 8. 风险、架构取舍与未决问题

### 8.1 架构取舍：纯 Rust 自研 vs 内嵌 FFmpeg 静态库

| 对比维度 | 路线 A：内嵌 FFmpeg（或 `librempeg`）静态库 | 路线 B（本文选定）：纯 Rust 自研 `crates/luma-codec` |
| :--- | :--- | :--- |
| **AC-4 覆盖能力** | 上游 FFmpeg **根本没有 AC-4 解码器**，仍被迫自行维护 `librempeg` 非官方分支与补丁集 | 直接瞄准 ETSI TS 103 190-1/-2，针对 Luma 需求（MP4 + 立体声/5.1 + A-JOC 双耳）精准实现 |
| **构建与分发体系** | 需引入 C 编译器/NASM/MSYS2 交叉编译环境，破坏当前“纯 Cargo 离线一键构建 + MSVC 确定性构建”（[`tools/package.py`](../tools/package.py) L412）；安装包体积膨胀 10–30 MiB | 100% 离线 `cargo build --release --locked --offline`，零外部二进制依赖，体积增量预计 < 1.5 MiB |
| **跨平台复用** | Android/iOS/macOS/Linux/Windows 需各自维护一套 C 构建脚本与符号裁剪 | 随 `luma-core` 天然跨 5 端编译，零平台适配成本 |
| **内存安全与崩溃隔离** | C 解码器历史 CVE 高发（越界写/UAF），需沙箱进程隔离 | 默认 `#![forbid(unsafe_code)]`，边界检查由 Rust 编译器保证 |
| **研发周期与人力成本** | DTS Core/XLL 极快（数周集成），但 AC-4 与 DTS-UHD 同样无官方上游 | **高**（AC-4 与 DTS 完整自研属于数人月级硬核 DSP 工程），但构成 Luma Music 的核心技术护城河与辨识度 |

**取舍结论**：因为上游 FFmpeg 本身并不解决 AC-4 与 DTS-UHD 流媒体解码问题，内嵌 FFmpeg 既破坏纯 Rust 离线工程体系、又无法真正解决核心痛点；相反，**按 M0–M6 分期推进纯 Rust `crates/luma-codec` 是唯一同时满足“无外置解码 + 跨平台纯 Rust + 差异化技术特色”的长期路线**。

### 8.2 主要技术风险与缓解策略

1. **风险 1（高）　QQ `3000` 的其他曲目可能启用不同配置**
   - 本机只验证了一个独立的 5.1 Profile 2 向量；分配模型 3/5、22 带模式与高分辨 VQ 仅有合成或边界单测。仅改写 `stsd` 的副本不能增加编码覆盖。
   - 继续采集不同曲目的合法向量，按配置、工具和分配模型分类。未实现的路径应返回明确的格式错误。
2. **风险 2（高）：AC-4 规范体量庞大（ETSI TS 103 190-1/-2 合计超千页），实现周期拉长**
   - *表现*：AC-4 同时包含多版本 TOC、ASF/SSF、A-CPL、A-SPX、Companding、A-JOC、ISF、EMDF 等十余个工具模块，且存在大量易错的变长位域与码本表。
   - *缓解*：严格坚持 **MVP 切片**——先只实现 M0 实测样本实际启用的 Profile 子集（例如 `bitstream_version == 2`、`fs_index == 1`、`frame_rate_index == 13`、基带 5.1 + A-SPX），把未命中的罕见广播特性（如多语言解说混音、22.2 声道、44.1 kHz 特殊帧率）显式返回 `UnsupportedFeature`，按需增量补齐；同时以 `OxideAV/oxideav-ac4`（MIT）和公开测试向量作为行为交叉核对基准。
3. **风险 3（高）：DTS:X 专有 MDA 动态对象元数据未完全公开**
   - *表现*：蓝光 DTS-HD MA 内嵌的 DTS:X MDA 动态对象部分缺乏完全公开的标准说明。
   - *缓解*：区分两种承载——对于 **DTS-UHD（`dtsx`）**，遵循公开的 ETSI TS 103 491 规范完整解码；对于 **DTS-HD MA（`dtsh`/`dtsl`）**，优先确保 Core + XLL 无损床层（含 5.1/7.1 及已知高度声道）100% 可播，不强求逆向未公开的专有 MDA 扩展。
4. **风险 4（中）：XLL 无损与 Core 残差叠加时的定点精度不一致**
   - *表现*：DTS-HD MA 的 XLL 编码的是“原始 PCM − 定点参考 Core”的残差；如果 Core QMF 用浮点计算，叠加 XLL 后会产生 1–2 LSB 的细微误差，无法达成 bit-exact。
   - *缓解*：M5 用独立的整数 IMDCT、QMF 和 LFE 合成 Core 预测值，以本机 FFmpeg `-cpuflags 0` 逐样本验证。新增位深、布局或滤波模式时继续检查原生整数输出。
5. **风险 5（中）：复杂空间渲染造成 CPU 占用过高影响 240 Hz 液态玻璃帧率**
   - *表现*：Luma 桌面空闲 CPU 预算极严（[`docs/verification-08.md`](verification-08.md) 实测约 0.44 核）。
   - *缓解*：双耳渲染坚持在 **QMF 子带域**完成（直接乘复数 HRTF 权重而非长时域 FIR 卷积），复用 `rustfft` 计算变换，并把单帧解码耗时纳入基准测试红线（48 kHz 下 < 1.5 ms/帧）。

### 8.3 未决问题清单（需在实施前拍板）

- [ ] **实测样本确认**：采集至少 3 首不同歌曲的 QQ `4000`（`D008`/`D0M8`）与 `3000`（`DT03`/`DTM3`）明文 `.mp4`，确认 `stsd` FourCC、`dac4`/`ddts`/`udts` 具体版本与启用的工具集（是否启用 A-SPX / A-CPL / A-JOC / LBR / Profile 2）。
- [ ] **输出模式 UI 入口**：是否在设置页「播放设备」或音质面板提供「空间音频输出：立体声 / 耳机双耳（Binaural）/ 多声道直通」开关？默认推荐 `StereoDownmix` 或 `BinauralHeadphone`？
- [ ] **E-AC-3（4300 `D005`）优先级**：是否将纯 Rust E-AC-3（ATSC A/52 Annex E）纳入 `crates/luma-codec` 后续里程碑，以最终彻底移除 [`src/transcode.rs`](../src/transcode.rs)？
- [x] **参考实现归属**　已采用 OxideAV/oxideav-ac4 0.0.11 中的数值表并登记 MIT 声明，见 §4.2。

---

## 9. 参考规范与公开链接

### 9.1 官方技术标准（一手来源）

- **Dolby AC-4 Part 1（声道编码与同步帧）**：ETSI TS 103 190-1 V1.4.1 — <https://www.etsi.org/deliver/etsi_ts/103100_103199/10319001/01.04.01_60/ts_10319001v010401p.pdf>
- **Dolby AC-4 Part 2（沉浸式、A-JOC 与 ISO BMFF `dac4`）**：ETSI TS 103 190-2 V1.3.1 — <https://www.etsi.org/deliver/etsi_ts/103100_103199/10319002/01.03.01_60/ts_10319002v010301p.pdf>
- **DTS Coherent Acoustics（Core / XCh / X96 / XXCh / XLL / LBR）**：ETSI TS 102 114 V1.6.1 — <https://www.etsi.org/deliver/etsi_ts/102100_102199/102114/01.06.01_60/ts_102114v010601p.pdf>
- **DTS-UHD（DTS:X 流媒体、`dtsx`/`udts`、FTOC 与对象/Ambisonics）**：ETSI TS 103 491 V1.2.1 — <https://www.etsi.org/deliver/etsi_ts/103400_103499/103491/01.02.01_60/ts_103491v010201p.pdf>
- **ISO BMFF 注册 FourCC（`ac-4`/`dac4`/`dtsc`/`dtsh`/`dtsl`/`dtse`/`dtsx`）**：MP4 Registration Authority — <https://mp4ra.org/>

### 9.2 开源项目与工单记录（仅作调研与合规边界核实）

- **FFmpeg AC-4 跟踪工单**：FFmpeg Trac #8349 — <https://trac.ffmpeg.org/ticket/8349>
- **FFmpeg 官方仓库（含 `libavcodec/dca*`）**：<https://git.ffmpeg.org/ffmpeg.git>
- **librempeg（含 `libavcodec/ac4dec.c`，GPL-3.0/含 AGPL 组件，严禁直接搬运）**：<https://github.com/librempeg/librempeg>
- **OxideAV `oxideav-ac4`（纯 Rust AC-4 解码器，MIT）**：<https://github.com/OxideAV/oxideav-ac4>
- **libdcadec（DTS-HD MA 参考实现，LGPL-2.1）**：<https://github.com/foo86/dcadec>
- **VideoLAN `libdca`（DTS Core，GPL-2.0-or-later）**：<https://www.videolan.org/developers/libdca.html>
- **Symphonia（Luma 当前使用的纯 Rust 解码框架，MPL-2.0）**：<https://github.com/pdeljanov/Symphonia>
- **rodio（Luma 当前使用的音频输出库，MIT/Apache-2.0）**：<https://github.com/RustAudio/rodio>

### 9.3 本仓库关联源码与文档

- [音频引擎](../src/audio.rs)中的 `MediaDecoder`、`open_file`、`open_stream`、`prepare_stream`、`CachedDecoder` 和 `play_progressive`
- QQ 音质码与流媒体：[`src/qq_phone_stream.rs`](../src/qq_phone_stream.rs)、[`src/qq_stream.rs`](../src/qq_stream.rs)、[`src/qq_native.rs`](../src/qq_native.rs)
- 渐进式共享缓冲：[`crates/luma-core/src/progressive.rs`](../crates/luma-core/src/progressive.rs)
- 本地外置转码路径：[`src/transcode.rs`](../src/transcode.rs)
- 许可与发布门禁：[`docs/qm-api-notices.md`](qm-api-notices.md)、[`tools/notices.py`](../tools/notices.py)、[`tools/package.py`](../tools/package.py)、[`docs/verification-08.md`](verification-08.md)
