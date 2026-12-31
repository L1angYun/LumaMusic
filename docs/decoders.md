# Luma 自研音频解码器设计文档（AC-4 / DTS 家族）

> **状态**：设计草案（仅设计，尚未实施代码改动）  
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

**当前完全不支持内置解码的格式**：Dolby AC-4（`ac-4`）、DTS Coherent Acoustics（`dtsc`）、DTS-HD（`dtsh`/`dtsl`/`dtse`）、DTS-UHD / DTS:X（`dtsx`）、在线流中的 AC-3/E-AC-3（`ac-3`/`ec-3`），以及 QQ 专有 AICodec（`nac`）。

### 1.2 在线 MP4 流的完整链路与精确拒绝点

以 QQ 音乐高规格流为例，码流从解析到被拒绝经过以下 5 个关键位置（所有行号均基于当前仓库快照）：

1. **音质码映射与前置降级门控** — [`src/qq_phone_stream.rs`](../src/qq_phone_stream.rs)：
   - `spec()`（L53–L82）定义上游文件名前缀与扩展名：
     - `3000`：`("DT03", ".mp4", Some(("DTM3", ".mmp4")))`，媒体槽位 `vs[30]`（L132），映射为 `Quality::Dts`（「DTS:X」，`playing_code()` L632，容器提示 `&["m4a"]`）。
     - `4000`：`("D008", ".mp4", Some(("D0M8", ".mmp4")))`，媒体槽位 `vs[35]`（L135），映射为 `Quality::Dolby`（「杜比全景声」，`playing_code()` L623，描述 `"Dolby Atmos AC-4"`，容器提示 `&["m4a"]`）。
     - 注：[`src/qq_native.rs`](../src/qq_native.rs) L265–L334 中，用户面对的档位名称区分了 `Quality::Dolby`（「杜比全景声」，覆盖原始码 `4000/4100/4200/4300`，含 AC-4 与 E-AC-3）与 `Quality::Galaxy`（「臻品全景声」，覆盖 `4500/5200/5300`，为 FLAC 空间音频或 Vorbis 714/916）。本文聚焦 **`4000`（Dolby Atmos AC-4）** 与 **`3000`（DTS:X）**，并兼顾本地 `.m4a`/`.mp4`/`.dts`/`.ac4` 文件。
   - **前置降级门控**：`compatibility()`（[`src/qq_phone_stream.rs`](../src/qq_phone_stream.rs) L246–L251）在环境变量 `QQMUSIC_NATIVE_SPATIAL != "1"`（L41–L44）时，会在 `candidate_codes()`（L287–L350）里将 `4000/4100/4200/4300` 自动前置降级为 `[5500, 4500, 700]`；而 `3000`（DTS:X）不自动降级，若用户手选则直接拿到 `DTM3`/`DT03` 流进入解码器并报错。

2. **边下边解与容器签名识别** — [`src/qq_stream.rs`](../src/qq_stream.rs)：
   - `fetch_native()` / `pump_native()`（L463–L571）通过 `Qmc2Map` / `Qmc2Rc4` 按绝对字节偏移解密 QMCv2 流，逐块写入 `luma_core::progressive::Writer`（单曲内存上限 512 MiB，64 KiB 分块存储，见 [`crates/luma-core/src/progressive.rs`](../crates/luma-core/src/progressive.rs) L12–L13）。
   - `identify()`（[`src/qq_stream.rs`](../src/qq_stream.rs) L614–L644）检验前 16 字节：只要偏移 4..8 为 `b"ftyp"` 且 major brand 为 `M4A `/`isom`/`iso2`/`iso5`/`iso6`/`dash`/`mp41`/`mp42` 等，即返回扩展名提示 `"m4a"`。单元测试 `nac_and_dtsx_containers_are_recognized`（L814–L825）已记录真实 `DTM3` 样本前 16 字节为 `00 00 00 1c 'f' 't' 'y' 'p' 'i' 's' 'o' 'm' 00 00 02 00`。
   - **短体探针卡点 1**：若整个音频体在发布前即接收完毕（`< 32 KiB`），`pump_native()` L560 与 `pump()` L736 直接调用 `rodio::Decoder::builder().with_data(...).build()`，非 Symphonia 编码会在此返回 `BAD_AUDIO`；OpenSubsonic 路径同理见 [`src/provider.rs`](../src/provider.rs) L811。

3. **Symphonia MP4 解封装拒绝点**（根因）：
   - `rodio::Decoder::builder().build()` 内部调用 `rodio::decoder::symphonia::SymphoniaDecoder::init()`（`rodio 0.21.1`），通过 `symphonia::default::get_probe().format()` 进入 `symphonia-format-isomp4 0.5.5`。
   - 在 `symphonia-format-isomp4/src/atoms/stsd.rs` L48–L75 中，`StsdAtom::read()` 仅匹配 `Mp4a`、`Alac`、`Flac`、`Opus`、`Mp3`、`Lpcm` 等已知音频 SampleEntry；遇到 `ac-4`、`dtsc`、`dtsh`、`dtsl`、`dtse`、`dtsx`、`ac-3`、`ec-3` 时，一律落入 `_ => SampleEntry::Other`，导致该轨 `codec_params.codec` 保持 `CODEC_TYPE_NULL`。
   - 随后 `rodio` 在 `SymphoniaDecoder::init()`（`rodio-0.21.1/src/decoder/symphonia.rs` L84–L90）查找首个 `codec != CODEC_TYPE_NULL` 的音轨失败，抛出 `Error::Unsupported("No track with supported codec")`，转换为 `DecoderError::UnrecognizedFormat`。

4. **Luma 播放器报错出口** — [`src/audio.rs`](../src/audio.rs)：
   - **在线流**：`open_stream()`（L842–L881）先用 `Decoder::builder()` 探测；若为 non-fast-start MP4（`moov` 在文件尾），L868–L871 调用 `reader.wait_finished()` 等待完整接收后重试。重试仍失败时，在 **L875–L876** 命中拒绝分支：
     ```rust
     } else if matches!(extension, Some("m4a" | "mp4")) {
         "音频编码不受支持（DTS:X、AC-4、E-AC-3 等需外置解码），或文件已损坏".into()
     }
     ```
   - **本地文件**：`stream_track()`（L1025–L1039）先调用 `transcode::prepare_cancellable()`（仅当 PATH 有 `ffprobe`+`ffmpeg` 且编码为 `ac-3`/`ec-3` 时转临时 WAV），AC-4/DTS 均返回 `Ok(None)`，随后 `open_file()`（L821–L839）直接交给 `rodio::Decoder` 并报错 `"音频格式不受支持或文件已损坏 (...)"`。

### 1.3 当前 PCM 输出格式与下游契约

`src/audio.rs` 对任何解码器的输出契约极其清晰，完全不耦合特定编解码器：

- **样本类型**：`Iterator<Item = f32>`，归一化浮点范围 `[-1.0, 1.0]`，多声道采用**交错排列（interleaved）**（如立体声 `[L0, R0, L1, R1, ...]`，5.1 为 `[FL, FR, FC, LFE, BL, BR, ...]`）。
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

在投入 DSP 编码之前，仓库现有代码已经暴露了一条极其关键的实测线索：

- 在 [`src/qq_phone_stream.rs`](../src/qq_phone_stream.rs) L747–L752 的实测注释中，Dua Lipa《Break My Heart》（时长约 3 分 41 秒 ≈ 221 秒）的 `3000`（`DT03`/`DTM3`）档位 `size_new[9] = 6_249_726` 字节（约 6.25 MiB），折算平均码率仅约 **226 kbps**。
- 对比几种 DTS 编码的典型码率：
  - **DTS-HD Master Audio（无损 `dtsh`/`dtsl` + XLL）**：5.1 48 kHz/24-bit 通常为 2,000–4,500 kbps（单曲 55–120 MiB），明显与 6.25 MiB 不符。
  - **DTS Coherent Acoustics Core（`dtsc`）**：常见 768 kbps 或 1,536 kbps（单曲 20–40 MiB），仍高于 226 kbps。
  - **DTS-UHD Profile 2（`dtsx` + `udts`，ETSI TS 103 491）** 或 **DTS-HD LBR / Express（`dtse`）**：流媒体优化档位，5.1 / 沉浸式常见码率恰在 **192–512 kbps** 区间！
- 同理，QQ `4000`（`D008`/`D0M8`，Dolby Atmos AC-4）常见流媒体码率为 256–384 kbps（AC-4 IMS / A-JOC 5.1+对象），而 `4300`（`D005`/`D0M5`）通常为 E-AC-3 JOC（448/768 kbps）。

**结论**：**M0 阶段必须先写一个只读容器探针（CLI/单测），对本地抓包/下载的真实 QQ `D008`（4000）与 `DT03`（3000）明文 `.mp4` 样本 dump `ftyp`、`moov/trak/mdia/minf/stbl/stsd` 的 FourCC、配置盒（`dac4`/`ddts`/`udts`）及前 3 个 sample 的前 32 字节**，以 100% 确认 `3000` 究竟是 `dtsx`（ETSI TS 103 491）、`dtsc`/`dtsh`（ETSI TS 102 114）还是 `dtse`。不要盲目先写无损 XLL 结果发现线上 3000 全是 DTS-UHD！

### 2.3 分期覆盖范围

| 分期 | 目标格式与规范 | 输出声道策略 | 覆盖场景 |
| :--- | :--- | :--- | :--- |
| **Phase 1（首版可用）** | **容器**：自研轻量 ISO BMFF 解封装（`ac-4`/`dtsc`/`dtsh`/`dtsl`/`dtse`/`dtsx`）<br>**AC-4**：ETSI TS 103 190-1/-2 立体声、5.1 声道（ASF/SSF、A-CPL、A-SPX）+ A-JOC 对象解码与立体声/双耳（Binaural）下混 | 默认输出 48 kHz（或 44.1 kHz）立体声 `f32` PCM，可选 5.1 多声道直通 | QQ 4000「杜比全景声」（`D008`/`D0M8`）与本地 `.m4a`/`.ac4` |
| **Phase 2（DTS 5.1 Core）** | **DTS Core**：ETSI TS 102 114 Core（16-bit/14-bit BE/LE）+ 5.1 声道 + XCh（6.1）+ X96（96 kHz）+ XXCh（7.1） | 立体声下混（ITU-R BS.775）或 5.1/7.1 直通 | 本地 `.dts`/`.mp4`（`dtsc`/`dtsh`）及兼容 Core 层的流媒体 |
| **Phase 3（DTS-HD MA / XLL）** | **DTS-HD MA**：ETSI TS 102 114 ExSS（`0x64582025`）+ XLL（`0x41A29547`）无损残差重构（Band 0/1、24-bit/48–192 kHz） | 无损直出 `f32`（24-bit 完整精度）或立体声下混 | 本地无损 DTS-HD MA（`dtsh`/`dtsl`）与蓝光提取音轨 |
| **Phase 4（DTS-UHD / DTS:X 对象渲染）** | **DTS-UHD（ETSI TS 103 491）** Profile 2（`dtsx` + `udts`）及 DTS:X MDA 对象/床层混合（I/S 声道 + 动态 3D 对象元数据 → 扬声器 VBAP / 耳机 HRTF 双耳渲染） | 立体声 / 耳机双耳 / 多声道床层 | QQ 3000「DTS:X」（若 M0 确认 `3000` 为 `dtsx`，则将 DTS-UHD Profile 2 **提前至 Phase 2** 与 DTS Core 互换优先级） |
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
  - 尾部（仅 `sync_word == 0xAC41`）：2 字节 `crc_word`，使用 **IBM CRC-16**（多项式 $x^{16} + x^{15} + x^2 + 1$，正向多项式 `0x8005`，初值 `0x0000`；校验覆盖范围包含 `frame_size` 与 `raw_ac4_frame`；需对照 ETSI TS 103 190-1 Annex G 核实初值与是否含 `sync_word`）。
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

**表 3.2-1：`fs_index` 与 `frame_rate_index` 对应帧长（ETSI TS 103 190-1 表 76 / TS 103 190-2）**：

| `fs_index` | 采样率 | 常见 `frame_rate_index` | 帧率 (fps) | 每帧 PCM 样本数（单声道） |
| :--- | :--- | :--- | :--- | :--- |
| `0` | 44,100 Hz | `13` | 43.0664 (`44100/1024`) | `1024`（或 `2048`，视倍帧） |
| `1` | 48,000 Hz | `0` / `1` | 23.976 / 24 | `2002` / `2000` |
| `1` | 48,000 Hz | `2` / `3` / `4` | 25 / 29.97 / 30 | `1920` / `1601.6`（序列 1602/1601）/ `1600` |
| `1` | 48,000 Hz | `5` / `6` / `7` / `8` / `9` | 47.95 / 48 / 50 / 59.94 / 60 | `1001` / `1000` / `960` / `800.8` / `800` |
| `1` | 48,000 Hz | `13` | 46.875 (`48000/1024`) | `1024`（音乐流媒体极常见，21.33 ms/帧） |

*(注：`frame_rate_index` 10–12、14–15 及 `frame_rate_fraction` / `n_wait_frames` 的精确采样数序列需对照 ETSI TS 103 190-1 Clause 4.3.3.2.5 核实。)*

#### 3.2.3 AC-4 核心信号处理与 PCM 重建流水线

```text
raw_ac4_frame
  │
  ▼
[1. TOC 解析 & Presentation 选择]
  ├─ 按输出目标选择最佳 Presentation（优先主音乐 Presentation；无须解码其余语言/解说子流）
  ├─ 依据 substream_index_table 定位目标 substream 切片
  │
  ▼
[2. Substream 频谱前端（SSF / ASF）]
  ├─ 时域结构解析：短窗/长窗切换、瞬态定位、TNS / 噪声填充参数
  ├─ 熵解码（AC-4 专用多维 VLC / 算术/分组码本）与反量化（标度因子 + 指数/尾数）
  ├─ Companding / 频谱修整
  ├─ 高级声道耦合（A-CPL）：低频核心声道间的幅度/相位参数化立体声重建
  │
  ▼
[3. 逆变换与混合滤波组]
  ├─ IMDCT + 窗函数叠加（OLA）得到基带时域或复数 QMF 子带信号
  ├─ 若启用 A-SPX（Advanced Spectral Extension）：
  │   ├─ 进入 64 通道复数 QMF 分析滤波组（Complex QMF）
  │   ├─ 按 A-SPX 参数执行高频搬移（patching）、包络整形、噪声与正弦分量注入
  │   └─ 输出全频带 64-band QMF 系数
  │
  ▼
[4. 沉浸式对象重建与元数据（IMS / IMD / A-JOC）]
  ├─ A-JOC（Advanced Joint Object Coding，Dolby Atmos 流媒体核心）：
  │   ├─ 以解码得到的 5.1/5.0/2.0 下混床层（downmix signals）为输入
  │   ├─ 在复数 QMF 域构建去相关信号（All-pass decorrelator）
  │   ├─ 解析时频网格上的 JOC 混合矩阵（wet/dry 系数）恢复 N 个床层+对象信号（如 12/16 对象）
  ├─ EMDF / OAMD（Object Audio Metadata）：读取对象 3D 坐标 (x,y,z)、大小、增益与动态范围（DRC/Dialnorm）
  │
  ▼
[5. 渲染、下混与 QMF 综合]
  ├─ 输出模式 A（Stereo 2.0）：应用标准下混矩阵（或直接输出原生 2.0 presentation / A-JOC 2.0 混合）
  ├─ 输出模式 B（Binaural 耳机双耳，面向 Atmos 空间感）：在 QMF 域对重建对象施加轻量 HRTF/ITD/ILD 滤波器（可复用公开 KEMAR/SOFA 简化滤波器组），大幅降低时域卷积开销
  ├─ 输出模式 C（5.1 / 7.1.4 多声道直通）：输出标准声道排列
  └─ 64 通道复数 QMF 综合滤波组 → 交错 f32 PCM
```

> **工程关键洞察**：对于 A-JOC 编码的 Atmos 流，其传输的基带本身就是一套高质量下混（常见 5.1 或 2.0）。因此 Phase 1 可以**两步走**：
> 1. 先打通 **基带声道解码（SSF + A-CPL + A-SPX + QMF）+ 标准下混**，此时 QQ 4000 AC-4 已经能无失真出声！
> 2. 再叠加上 **A-JOC 矩阵上混 + EMDF/OAMD + QMF 域双耳渲染**，兑现真正的空间音频体验。

#### 3.2.4 AC-4 同步帧与 TOC 解析伪代码（Rust 风格）

```rust
/// IBM CRC-16 (poly 0x8005, init 0x0000); 校验范围需对照 TS 103 190-1 Annex G 核实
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
    let single_substream = br.read_bool()?;
    Ok(Ac4TocHeader {
        bitstream_version,
        sequence_counter,
        wait_frames,
        fs_index,
        frame_rate_index,
        iframe_global,
        single_substream,
    })
}
```

---

### 3.3 第 3 层：DTS 家族（ETSI TS 102 114 & ETSI TS 103 491）

DTS 家族在 MP4 容器中存在两大技术分支，**必须区分清楚**：

| 分支 | 标准文档 | MP4 `stsd` FourCC | 配置 Box | 典型形态 |
| :--- | :--- | :--- | :--- | :--- |
| **DCA / DTS-HD 家族** | ETSI TS 102 114 | `dtsc`（Core）<br>`dtsh`（Core+ExSS/HD）<br>`dtsl`（无 Core 纯 XLL）<br>`dtse`（LBR/Express） | `ddts` (`DTSSpecificBox`) | 传统 5.1 Core、6.1/7.1、96 kHz、DTS-HD MA 无损、蓝光 DTS:X（XLL 内嵌对象/高度） |
| **DTS-UHD / DTS:X 流媒体** | ETSI TS 103 491 | `dtsx` | `udts` (`DtsUhdSpecificBox`) | 流媒体沉浸式（Profile 2，声道/对象/Ambisonics 混合），**高度疑似 QQ `3000` (`DT03`/`DTM3`) 形态** |

#### 3.3.1 MP4 配置盒：`ddts` 与 `udts`

- **`ddts` (`DTSSpecificBox`)**（ETSI TS 102 114 Annex E / ISO BMFF）：
  - `DTSSamplingFrequency`（32b BE，Hz）
  - `maxBitrate`（32b BE，bps）
  - `avgBitrate`（32b BE，bps）
  - `pcmSampleDepth`（8b：`16` 或 `24`）
  - `FrameDuration`（2b：`0=512`, `1=1024`, `2=2048`, `3=4096` 样本）
  - `StreamConstruction`（5b：标识 Core / XCh / X96 / XXCh / XLL / LBR 组合）
  - `CoreLFEPresent`（1b）、`CoreLayout`（6b）、`CoreSize`（14b）、`StereoDownmix`（1b）、`RepresentationType`（3b）、`ChannelLayout`（16b）、`MultiAssetFlag`（1b）、`LBRDurationMod`（1b）、`ReservedBoxPresent`（1b）、`Reserved`（5b）。
- **`udts` (`DtsUhdSpecificBox`)**（ETSI TS 103 491 Annex C）：
  - 包含 `DecoderProfileCode`（6b，Profile 2 标识）、`FrameDurationCode`（2b）、`MaxPayloadCode`（3b）、`NumPresentationsCode`（5b）、`ChannelMask`（32b）、`BaseSamplingFrequencyCode`（1b）、`SampleRateMod`（2b）、`RepresentationType`（3b）、`StreamConstruction` 等（**具体字节打包位宽需对照 ETSI TS 103 491 Annex C 核实**）。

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
| `0x41A29547` | `SYNC_XLL` | XLL 无损扩展（DTS-HD Master Audio） |
| `0x0A801921` | `SYNC_LBR` | LBR 低码率扩展（DTS Express） |
| `0x40411BF2` | `SYNC_UHD_FTOC_SYNC` | DTS-UHD（ETSI TS 103 491）Sync Frame FTOC |
| `0x71C442E8` | `SYNC_UHD_FTOC_NONSYNC` | DTS-UHD Non-Sync Frame FTOC |

##### B. Core Frame Header 字段与位域（紧跟 32-bit `SYNC`）

| 偏移（bit） | 字段 | 位宽 | 含义 |
| :--- | :--- | :---: | :--- |
| 0 | `SYNC` | 32 | `0x7FFE8001`（若为 14-bit/LE 先经流重组器转为标准大端比特流） |
| 32 | `FTYPE` | 1 | `1` = 正常帧，`0` = 结束帧（termination frame） |
| 33 | `SHORT` | 5 | 结束帧缺少的样本块数（正常帧为 `31`） |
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
| 80 | `EXT_AUDIO_ID` | 3 | 扩展音频类型（`0`=XCh、`2`=X96、`6`=XXCh 等；需对照 TS 102 114 表 5.4 核实） |
| 83 | `EXT_AUDIO` | 1 | 是否包含帧内扩展音频 |
| 84 | `ASPF` | 1 | 音频同步字插入标志 |
| 85 | `LFF` | 2 | 低频效果声道（LFE）标志：`0`=无、`1`=128x 插值、`2`=64x 插值（最常见） |
| 87 | `HFLAG` | 1 | 预测器历史标志（`0` = 清零历史，可用于随机访问/seek 恢复） |
| 88 | `HCRC` | 0/16 | 仅 `CPF == 1` 时存在，校验帧头与主音频头 |
| +0 | `FILTS` | 1 | 多速率插值器切换（`0`=非完美重构 FIR，`1`=完美重构 PR FIR，决定 512 阶 QMF 系数表） |
| +1 | `VERNUM` | 4 | 编码器修订号（`6`/`7` 常见） |
| +5 | `CHIST` | 2 | 复制历史 |
| +7 | `PCMR` | 3 | 源 PCM 位深与 ES 矩阵环绕标志（16/20/24-bit） |
| +10 | `SUMF` / `SUMS` | 1+1 | 前置/环绕和差编码标志 |
| +12 | `DIALNORM` / `DNG` | 4 | 对白归一化增益（取决于 `VERNUM`，需对照 TS 102 114 Clause 5.3.1 核实） |

##### C. Core 子帧解码与 32 子带 QMF 综合流水线

```text
Core Frame Payload
  ├── Primary Audio Coding Header (PACH)
  │   ├── SUBS (4b): 子帧数量 = SUBS + 1
  │   ├── PCHS (3b): 主声道数 = PCHS + 1（5.1 为 5 个全频声道 + 1 个独立 LFE）
  │   ├── SUBBAND_ACTIVITY[ch] (5b): 每声道活跃子带数 (2..=32)
  │   ├── VQ_START_SUBBAND[ch] (5b): 矢量量化起始高频子带
  │   ├── JOINT_INTENSITY_INDEX[ch] (3b): 联合强度编码源声道
  │   ├── TRANSIENT_MODE_CODE_BOOK[ch] (2b), SCALE_FACTOR_CODE_BOOK[ch] (3b)
  │   ├── BIT_ALLOCATION_QUANTIZER[ch] (3b), QUANTIZATION_INDEX_CODEBOOK[ch][1..10]
  │   └── SCALE_FACTOR_ADJUSTMENT[ch][1..10] + 可选 AUX/XCh/X96/XXCh 扩展
  │
  └── for sf in 0..SUBS: Subframe
      ├── Subframe Header:
      │   ├── SUBSUBFRAMES (2b): 子子帧数 (1..=4)
      │   ├── PARTIAL_SUBSUBFRAMES (3b)
      │   ├── PREDICTION_MODE[ch][sb] (1b) & PREDICTION_VQ_INDEX (12b) ──► 4 阶 ADPCM 预测系数
      │   ├── BIT_ALLOCATION (ABITS[ch][sb]): Huffman/定长查表，确定每子带量化位宽 (0..=26)
      │   ├── TRANSITION_MODE (瞬态窗口切换位置)
      │   ├── SCALE_FACTORS[ch][sb] (6-bit/7-bit RMS 查表，支持 Huffman 差分)
      │   └── JOINT_SUBBAND_SCALE_FACTOR, DYNAMIC_RANGE_COEFF, EMBEDDED_DOWNMIX
      │
      ├── for ssf in 0..SUBSUBFRAMES: Subsubframe（每 subsubframe 固定 8 个子带样本）
      │   ├── ABITS == 0 ──► 置零（或高频 VQ 查表）
      │   ├── ABITS == 1 ──► 1024 项 32-样本矢量量化表（VQ）
      │   ├── ABITS in 2..=10 ──► Huffman / 块打包反量化（TMODE / 3-level / 5-level / 7-level / 9-level 等）
      │   ├── ABITS >= 11 ──► 定长有符号整数反量化
      │   ├── 乘以 SCALE_FACTOR，必要时执行 4 阶 ADPCM 逆预测
      │   └── 联合强度声道（Joint Intensity）按源声道子带样本 × 联合尺度因子复制
      │
      ├── LFE 通道解码（每帧 NBLKS/2 个样本）→ 64 阶 FIR（64x/128x）插值至主采样率
      └── 32 子带 QMF 综合滤波组（Polyphase Synthesis Filterbank）：
          每通道 512 样本滑动窗口 + 32 点余弦调制变换（可用 32 点快速 DCT/FFT 优化）→ 32 个时域 PCM 样本
```

#### 3.3.3 ExSS（`0x64582025`）与扩展层（XCh / X96 / XXCh / XLL）

- **ExSS Header**：紧跟 Core 帧（或作为无 Core 帧独立存在，如 `dtsl`），同步字 `0x64582025`，携带 `nExtSSIndex`、扩展帧字节长（16b 或 20b）、静态/动态资产描述符（`AssetDescriptor`），精确指出本帧内各扩展负载（Core、XCh、X96、XXCh、XLL、LBR）的字节偏移与长度。
- **XCh（`0x5A5A5A5A`）**：复用 Core 语法解码单个扩展后中置声道（Cs），叠加回 5.1 形成 6.1。
- **X96（`0x1D95F262`）**：复用 Core 语法解码高频段子带（32..64），配合 64 子带 QMF 综合将 48 kHz 核心重建为 96 kHz。
- **XXCh（`0x47004A03`）**：ExSS 内的多声道扩展，支持 7.1（Lss/Rss/Lsr/Rsr）及去矩阵化（decoupling）还原独立声道。
- **XLL（`0x41A29547`，DTS-HD Master Audio 无损核心）**：
  - **Common Header**：`nVersion`、`nHeaderSize`、`nBits4FrameFsize`、`nLLFrameSize`、`nNumChSetsInFrame`、`nSegmentsInFrame`、`nSmplInSeg`、`nBits4SSize`、`nBandDataCRCEn`、`bScalableLSBs`、`nBits4ChMask`。
  - **Channel Set Sub-Header（每个声道组）**：声道数 `nChSetLLChannel`、残差编码标志 `bResidualEncode`（`1` 表示编码的是相对 Core 的残差，`0` 表示直接无损编码）、有效位深 `nBitResolution`、原始位深 `nBitWidth`、采样率、声道去相关阶数与系数（`nChSetDownmixType` / `nNumChSetsInFrame`）、高频段（Band 1，用于 96/192 kHz）标志。
  - **NAVI（Navigation Table）**：给出每个 Segment × 每个 Band × 每个 Channel Set 的精确字节大小，便于错误隔离与跳转。
  - **无损解码核心（整数精确运算，不可引入浮点舍入！）**：
    1. 每个 Segment 内对每个声道读取 Rice/Golomb 参数 `k`（或固定位宽逃逸），解码整数预测残差；
    2. 按阶数 `0..=15` 执行定点自适应线性预测（LPC）或固定阶差分预测（1/2/3 阶）；
    3. 按声道对执行可逆去相关逆变换（整数提升/移位矩阵）；
    4. 若 `bResidualEncode == 1`：将定点重建的 Core 信号（需与 ETSI TS 102 114 规定的定点 Core 综合对齐，否则会有极小 LSB 偏差！）与 XLL 残差逐样本相加，再左移补齐 `ScalableLSBs`；
    5. 最终归一化除以 $2^{\text{bit\_width}-1}$ 输出 `f32` PCM。

#### 3.3.4 DTS:X 与 DTS-UHD（ETSI TS 103 491）对象音频

- **蓝光形态（DTS-HD MA + DTS:X）**：在 XLL 通道组之外附加扩展资产（包含高度声道床层或专有 MDA 动态对象元数据；其中床层高度声道如 7.1.4 的 Ltf/Rtf/Ltr/Rtr 在开源世界已有明确映射，而专有 MDA 动态对象流未完全公开在 TS 102 114 中，详见第 7、8 节风险说明）。
- **流媒体形态（DTS-UHD，`dtsx`，ETSI TS 103 491）**：
  - 帧结构由 **FTOC（Frame Table of Contents）** 引导：32-bit `unSyncWord` 为 `0x40411BF2`（Sync Frame，携带完整音频对象表/声道配置，支持随机 seek）或 `0x71C442E8`（Non-Sync Frame）。
  - 载荷划分为 **Navigation Table** + 多个 **Chunk**（元数据 Chunk：对象 3D 坐标/包络/渲染提示；音频载荷 Chunk：基于 MDCT/子带滤波组的感知编码或无损扩展，支持声道床层、独立对象及 HOA Ambisonics）。
  - 解码渲染时统一将床层与对象送入 **空间渲染器（Renderer）**：双声道耳机走轻量 HRTF/双耳下混，立体声扬声器走 ITU 2.0 折叠，多声道设备走 VBAP 空间平移。
  - **关键确认点**：待 M0 实测 QQ `DT03`/`DTM3` 样本后，若确认 `stsd` 为 `dtsx`，则依据 ETSI TS 103 491 公开 PDF 完整展开 Chunk 语法与 MDCT 频谱解码表（**具体码本索引与窗型参数需对照 ETSI TS 103 491 原文核实**）。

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
- **工程配套登记项（未来实施时需同步更新）**：
  - [`Cargo.toml`](../Cargo.toml) `[workspace] members` & `default-members` 加入 `"crates/luma-codec"`，`[dependencies]` 加入 `luma-codec = { path = "crates/luma-codec" }`；
  - [`tools/notices.py`](../tools/notices.py) L19 `FIRST_PARTY` 登记 `"luma-codec": "crates/luma-codec/Cargo.toml"`（许可固定为 `GPL-3.0-only`）；
  - [`tools/package.py`](../tools/package.py) L74 `PUBLIC_DIRECTORIES` 加入 `"crates/luma-codec/src": {".rs"}` 及子目录。
- **离线 Cargo 依赖约束**：`crates/luma-codec` 尽量**零新增外部 crate**；若需要 FFT（加速 QMF/MDCT），直接复用当前离线缓存中已有的 `rustfft = "6"`（[`Cargo.lock`](../Cargo.lock) 已锁定 `rustfft 6.4.1`，MIT/Apache-2.0）。

### 4.2 模块划分

```text
crates/luma-codec/
├── Cargo.toml                  # license = "GPL-3.0-only", edition = "2024"
└── src/
    ├── lib.rs                  # #![forbid(unsafe_code)]（simd 特性外）, 公开 API 重导出
    ├── error.rs                # CodecError 分层错误定义
    ├── bitstream.rs            # 高性能零拷贝大端 BitReader（64-bit 位缓存）+ 14-bit/LE 流适配器
    ├── crc.rs                  # IBM CRC-16 (AC-4), CRC-CCITT (DTS Core/XLL)
    ├── probe.rs                # 容器与裸流格式探测（MP4 stsd / AC-4 sync / DTS sync）
    ├── container/
    │   ├── mod.rs              # Demuxer trait, TrackInfo, SamplePacket
    │   └── mp4.rs              # 音频专用 ISO BMFF 解封装（moov/stbl + fMP4 moof/trun + dac4/ddts/udts）
    ├── dsp/
    │   ├── mod.rs
    │   ├── mdct.rs             # IMDCT / 混合窗 OLA（基于 rustfft 或纯 Rust Split-Radix）
    │   ├── qmf.rs              # 64-band 复数 QMF（AC-4）+ 32/64-band 实数 QMF（DTS）
    │   ├── downmix.rs          # ITU-R BS.775 5.1/7.1 → 2.0 标准下混、峰值保护限幅
    │   └── binaural.rs         # QMF 域轻量双耳渲染器（HRTF / ITD / ILD，用于 Atmos / DTS:X 耳机模式）
    ├── ac4/
    │   ├── mod.rs              # Ac4Decoder（实现 AudioDecoder）
    │   ├── sync.rs             # 0xAC40/0xAC41 帧同步与 CRC 校验
    │   ├── dsi.rs              # MP4 dac4 box 解析
    │   ├── toc.rs              # ac4_toc / presentation v1/v2 / substream_group / index_table
    │   ├── tables.rs           # ETSI TS 103 190 量化、VLC、窗系数与频带表
    │   ├── ssf.rs              # 频谱前端（SSF/ASF）熵解码、反量化、IMDCT
    │   ├── acpl.rs             # Advanced Channel Coupling (A-CPL)
    │   ├── aspx.rs             # Advanced Spectral Extension (A-SPX)
    │   ├── ajoc.rs             # Advanced Joint Object Coding (A-JOC) 上混与去相关
    │   └── ims.rs              # EMDF / OAMD 元数据、响度与对白增强
    ├── dts/
    │   ├── mod.rs              # DtsDecoder / DtsUhdDecoder（实现 AudioDecoder）
    │   ├── sync.rs             # Core/ExSS/XLL/UHD 同步字识别与 14-bit 解包
    │   ├── dsi.rs              # MP4 ddts / udts box 解析
    │   ├── tables.rs           # ETSI TS 102 114 Huffman、VQ、ADPCM、512 阶 QMF 系数表
    │   ├── core.rs             # Core 帧头、PACH、子帧解码、LFE 插值、32-band QMF
    │   ├── exss.rs             # ExSS 资产表、XCh (6.1)、X96 (96kHz)、XXCh (7.1)
    │   ├── xll.rs              # XLL 无损残差解码器（全定点整数链路）
    │   └── uhd.rs              # ETSI TS 103 491 DTS-UHD FTOC、Chunk、对象/床层解码
    └── source.rs               # 统一解码迭代器 PcmStream<R>（供 Luma src/audio.rs 适配 rodio::Source）
```

### 4.3 公开 Rust API 设计

```rust
use std::io::{Read, Seek};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecKind {
    Ac4,
    DtsCore,
    DtsHd,       // Core + ExSS (XCh/X96/XXCh/XLL)
    DtsLossless, // 无 Core 纯 XLL (dtsl)
    DtsUhd,      // ETSI TS 103 491 (dtsx)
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
    /// 同步字无效或丢失
    InvalidSync,
    /// 码流语法/范围非法（含静态定位描述，不泄露敏感信息）
    InvalidData(&'static str),
    /// CRC-16 校验失败
    ChecksumMismatch,
    /// 遇到尚未实现的规范子特性（如早期版本尚未覆盖的离散对象/Profile）
    UnsupportedFeature(&'static str),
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
- **零热路径堆分配**：
  - `Mp4Demuxer` 维护一个可复用的 `packet_buf: Vec<u8>`（上限 `max_packet_bytes`，默认 4 MiB），每帧 `read_exact` 复用该缓冲区；
  - `AudioDecoder` 内部的所有 QMF 历史缓冲（如 64×640 复数状态）、MDCT 重叠窗、XLL 整数残差数组均在构造时一次分配完毕，帧间零 `malloc/free`；
  - 典型单实例内存占用估算：AC-4 5.1+A-JOC 约 **1.5–3 MiB**，DTS-HD MA 7.1 XLL 约 **2–4 MiB**，远低于单曲 512 MiB 流缓冲。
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
| MP4 容器控制力 | 需修改 `symphonia-format-isomp4` 的 `StsdAtom` 枚举与全局 `CODEC_TYPE_*` | 自研 `Mp4Demuxer` 原生支持 `dac4`/`ddts`/`udts`、I-frame/Sync Frame 精确 seek、`elst` gapless |
| 错误信息与状态机掌控 | Symphonia 错误会被 `rodio` 压缩为 `DecoderError::UnrecognizedFormat` | `CodecError` 可直接向 UI 输出精确提示（如加密拒绝、CRC 异常、Profile 信息） |
| 实施改动量 | 高（需维护第三方 fork，破坏 `tools/notices.py` 源校验） | **极低**（仅替换 `src/audio.rs` 内 `Decoder<R>` 为 `MediaDecoder<R>`，外加 3 处短体探针） |

**决策**：采用 **方案 B**。

### 5.2 统一解码器适配层（位于 `src/audio.rs`）

```rust
// 建议在 src/audio.rs 新增（或拆为 src/decoder.rs）
struct LumaRodioSource<R: std::io::Read + std::io::Seek>(luma_codec::PcmStream<R>);

impl<R: std::io::Read + std::io::Seek> Iterator for LumaRodioSource<R> {
    type Item = f32;
    #[inline]
    fn next(&mut self) -> Option<f32> {
        self.0.next()
    }
}

impl<R: std::io::Read + std::io::Seek> rodio::Source for LumaRodioSource<R> {
    fn current_span_len(&self) -> Option<usize> { None }
    fn channels(&self) -> u16 { self.0.info().output_channels }
    fn sample_rate(&self) -> u32 { self.0.info().sample_rate }
    fn total_duration(&self) -> Option<Duration> { self.0.total_duration() }
    fn try_seek(&mut self, pos: Duration) -> Result<(), rodio::source::SeekError> {
        self.0.try_seek(pos).map_err(|_| rodio::source::SeekError::NotSupported {
            underlying_source: "luma_codec",
        })
    }
}

enum MediaDecoder<R: std::io::Read + std::io::Seek> {
    Rodio(Decoder<R>),
    Luma(LumaRodioSource<R>),
}
// MediaDecoder<R> 透明转发 Iterator<Item = f32> 与 rodio::Source 的全部方法
```

### 5.3 精确插入点与逐文件改动清单

| 文件与精确行号 | 现有签名 / 逻辑 | 集成后变化 |
| :--- | :--- | :--- |
| [`src/audio.rs:821-839`](../src/audio.rs) `open_file` | `fn open_file(path: &Path) -> Result<Decoder<File>, String>` | 返回 `Result<MediaDecoder<File>, String>`：对于 `.m4a`/`.mp4`/`.dts`/`.ac4` 先调用 `luma_codec::PcmStream::open`（轻探头）；返回 `UnsupportedFormat` 时 `file.rewind()` 后走原有 `Decoder::builder()` |
| [`src/audio.rs:842-881`](../src/audio.rs) `open_stream` | `fn open_stream(reader: &Reader, extension: Option<&str>) -> Result<Decoder<Reader>, String>` | 返回 `Result<MediaDecoder<Reader>, String>`：当 `matches!(extension, Some("m4a" \| "mp4" \| "dts" \| "ac4") \| None)` 时，先用 `luma_codec` 探测；若返回 `NeedCompleteStream`（non-fast-start MP4），复用 `reader.wait_finished()` 后以完整长度重试；返回 `UnsupportedFormat` 则 rewind 交 `rodio::Decoder`。同步更新 **L876** 文案（去除已内置支持的格式名称） |
| [`src/audio.rs:883-922`](../src/audio.rs) `prepare_stream` | `Result<Option<Decoder<Reader>>, String>` | 返回类型改为 `Result<Option<MediaDecoder<Reader>>, String>`；内部 `try_seek`、逐帧快进兜底、`audio_format` 全部零逻辑改动 |
| [`src/audio.rs:953-973`](../src/audio.rs) `verify_replacement_core` | 调用 `prepare_stream` + `audio_format` + 试解 40 ms | **零逻辑改动**，天然支持中途切换至 AC-4 / DTS:X 时的无缝位置核验 |
| [`src/audio.rs:985-992`](../src/audio.rs) `audio_format` | `fn audio_format(decoder: &impl Source) -> Result<(u32, u16), String>` | 无需修改（`MediaDecoder` 实现 `Source`） |
| [`src/audio.rs:994-1000`](../src/audio.rs) `CachedDecoder` | `decoder: Decoder<File>` | 改为 `decoder: MediaDecoder<File>` |
| [`src/audio.rs:1001-1064`](../src/audio.rs) `stream_track` | 本地文件先 `transcode::prepare_cancellable`，再 `open_file` | 若本地文件经 `luma_codec::probe` 确认为 AC-4/DTS，直接跳过 `transcode::prepare_cancellable`（不再唤起 `ffprobe`） |
| [`src/audio.rs:1066-1113`](../src/audio.rs) `play_progressive` | `decoder: &mut Decoder<Reader>` | 改为 `decoder: &mut MediaDecoder<Reader>`（或泛型 `S: Source + Send`），其余 40 ms 预热、作用域线程、10 ms 批量发布、`Buffer`/`Render`/`Analyzer` 全部保持不变 |
| [`src/qq_stream.rs:560`](../src/qq_stream.rs), [`src/qq_stream.rs:736`](../src/qq_stream.rs), [`src/provider.rs:811`](../src/provider.rs) | 短体直接调 `rodio::Decoder::builder()` 探针 | 抽取统一 `crate::audio::probe_complete_stream(reader, len, ext)`，确保短 AC-4/DTS 样本也能通过校验 |
| [`src/qq_phone_stream.rs:41-44, 246-251`](../src/qq_phone_stream.rs) | `compatibility()` 强制将 `4000` 降级至 `5500/4500/700` | Phase 1 完成后移除 `4000` 的降级规则（保留 `4100/4200/4300` 直至确认编码或完成 E-AC-3 支持）；`3000` 在对应 DTS 阶段完成后直接可播 |

### 5.4 渐进流式读取、Seek 与采样率/声道一致性保障

1. **渐进流（Fast-Start vs Non-Fast-Start）**：
   - `Mp4Demuxer::open` 仅顺序扫描顶层 box 头（每步读 8/16 字节）。若 `moov` 在 `mdat` 之前，读完 `moov`（通常数 KiB–数十 KiB）即刻起播，不触碰文件尾，完美契合 `progressive::Reader` 的边下边播。
   - 若先遇到 `mdat` 而未见 `moov`：当 `byte_len` 已知且未就绪时返回 `CodecError::NeedCompleteStream`，触发 `open_stream` 调用 `reader.wait_finished()` 等待尾部 `moov` 到达后重试（中断旗标 `track.cancelled` 随时可唤醒取消，见 [`crates/luma-core/src/progressive.rs`](../crates/luma-core/src/progressive.rs) L263–L279）。
2. **精确 Seek 状态机**：
   - 给定目标时间 $t$，结合 `elst` 偏移换算为媒体时间戳 $T = \lfloor t \cdot \text{timescale} \rfloor$；
   - 在 `stts` 中二分定位目标 sample 序号 $k$；
   - **关键帧/预热回退（Pre-roll）**：
     - AC-4：向前回溯至最近的 I-frame（`stss` 或 `b_iframe_global == 1`），若无 `stss` 则默认回退 2 帧预热滤波组；
     - DTS Core/XLL：向前回退 1–2 帧（清零历史后预热 QMF 512 阶窗与 ADPCM 预测器）；
     - DTS-UHD：回溯至最近的 `0x40411BF2` Sync Frame；
   - 调用 `decoder.reset()` → 从预热帧开始解码并丢弃多余样本，直至精确到达目标样本点 $T$，杜绝 seek 爆音。
3. **采样率/声道动态变化处理**：
   - 在 `DecodeConfig::output_mode` 为 `StereoDownmix` 或 `BinauralHeadphone` 时，无论流内子流或 presentation 声道数如何变化（如 5.1 ↔ 2.0），输出端恒定为 `2 ch`；
   - 若极少数流发生跨帧采样率跳变（如 48 kHz ↔ 96 kHz），解码器通过 `CodecError::InvalidData` 拒绝对话级非法跳变或在输出边界按首帧采样率重采样，保障 [`src/audio.rs`](../src/audio.rs) 的 `Buffer` 与 `Analyzer` 契约永不破坏。

---

## 6. 分阶段里程碑与测试矩阵

### 6.1 里程碑路线图（M0–M6）

| 里程碑 | 核心交付物 | 输入 → 输出 | 可量化验收标准 |
| :--- | :--- | :--- | :--- |
| **M0：容器探针与真机样本测绘** | `crates/luma-codec` 骨架、`bitstream.rs`、`crc.rs`、`container/mp4.rs`、`ac4/dsi.rs`、`ac4/toc.rs`、`dts/sync.rs`、`dts/dsi.rs` | 输入：本地及 QQ 实测 `D008`（4000）、`DT03`（3000）明文 `.mp4`、合成 MP4<br>输出：结构化 JSON/文本报告（`stsd` FourCC、box 字段、前 10 帧头/时间戳/时长） | 1. 100% 明确 QQ `4000` 与 `3000` 实际编码档位；<br>2. 准确解析 fast-start / non-fast-start / fMP4；<br>3. 拒绝 CENC 加密流；<br>4. 畸形 MP4 模糊测试 0 panic |
| **M1：管线接线与占位验证** | `src/audio.rs` `MediaDecoder<R>` 适配层 + 3 处探针替换 + `tools/notices.py`/`package.py` 登记 | 输入：现有全套 FLAC/MP3/AAC/WAV/Ogg 测试 + 合成 LumaSource<br>输出：完整音频管线回放与 seek | 现有 724+ 单元与集成测试全部通过；`cargo test --offline` 零回归；`tools/notices.py` 与 `test_release_boundary.py` 通过 |
| **M2：AC-4 基带解码（立体声 / 5.1）** | `ac4/{sync,ssf,acpl,aspx,tables}` + `dsp/{mdct,qmf,downmix}` | 输入：ETSI TS 103 190 合成/采集的 2.0 与 5.1 AC-4（MP4 与裸 `.ac4`）<br>输出：48/44.1 kHz 立体声 `f32` PCM | 与参考解码 WAV 对比：RMS 误差 ≤ `-60 dBFS`（目标 ≤ `-70 dBFS`），时长误差 ≤ 1 帧；48 kHz 单帧解码耗时 < 2 ms；支持精准 seek 与边下边播 |
| **M3：AC-4 A-JOC + 双耳渲染（QQ 4000 正式上线）** | `ac4/{ajoc,ims}` + `dsp/binaural` + 放开 `qq_phone_stream.rs` 对 `4000` 降级门控 | 输入：QQ `4000`（Dolby Atmos AC-4）在线流与本地 Atmos `.m4a`<br>输出：立体声 / 耳机双耳空间音频 PCM | 实测播放 QQ 4000 流首帧起播 < 1 s、拖动进度条无爆音、中途在 SQ/母带/杜比间切换通过 `verify_replacement_native`；A-JOC 声像能量分布与参考一致 |
| **M4：DTS 5.1 Core + XCh/X96/XXCh** | `dts/{core,exss,tables}` + 32/64-band 实数 QMF | 输入：DTS 5.1 Core（16-bit BE/LE、14-bit）、6.1 XCh、96 kHz X96、7.1 XXCh（`.dts` 与 `dtsc`/`dtsh` MP4）<br>输出：立体声下混 / 多声道 `f32` PCM | 与 FFmpeg `dca` 参考输出对比：5.1 Core RMS 误差 ≤ `-72 dBFS`（16-bit 等效合规），96 kHz X96 频响延伸至 48 kHz；全流程零堆重分配 |
| **M5：DTS-HD MA Lossless（XLL）** | `dts/xll.rs`（全定点残差重构） | 输入：16/24-bit 48/96/192 kHz `dtsh`/`dtsl` DTS-HD MA 样本<br>输出：无损 `f32` PCM（及单测用 `i32` 整数接口） | 与 FFmpeg `dca` 参考解码逐样本整数对比 **bit-exact（0 LSB 误差）**，覆盖 2.0 / 5.1 / 7.1 与 Band 0/1 |
| **M6：DTS-UHD（ETSI TS 103 491）/ DTS:X 渲染（QQ 3000 正式上线）** | `dts/uhd.rs`（若 M0 确认 QQ 3000 为 `dtsx`，**此项与 M4 调换顺序优先实施**）+ 空间对象渲染接入 `dsp/binaural` | 输入：QQ `3000`（`DT03`/`DTM3`）在线流与 DTS:X 样本<br>输出：立体声 / 双耳 / 多声道 `f32` PCM | 实测播放 QQ 3000 流完整通关（起播、暂停、seek、音质切换、下载后本地回放均不依赖外置解码） |

### 6.2 测试向量存放规范与获取方式

> **仓库打包硬约束**：[`tools/package.py`](../tools/package.py) L92–L97 的 `PRIVATE_EXTENSIONS` 明确禁止在 Git 仓库中提交 `.mp4`、`.m4a`、`.dts`、`.ac3`、`.eac3`、`.wav`、`.flac` 等二进制音频文件，否则发布构建会直接失败。

因此测试向量严格分为三层：

1. **仓内离线单元测试（默认 `cargo test --offline` 必跑）**：
   - 纯 Rust 代码构造的微型合成码流（沿用 [`src/provider_progress_tests.rs`](../src/provider_progress_tests.rs) L417 与 [`src/qq_stream.rs`](../src/qq_stream.rs) L780 的做法）：最小 `ftyp+moov+stsd(dac4/ddts/udts)+mdat`、合法/损坏 `0xAC40`/`0xAC41` 帧、DTS 14-bit/16-bit 帧头、CRC 黄金向量、QMF/IMDCT 冲激与完美重构测试（PR 误差 < `1e-5`）、XLL 定点预测与 Rice 编解码闭环测试。
2. **本机隔离语料库（`checks/codec-vectors/`，已被 `PRIVATE_DIRS` 与 `.gitignore` 忽略）**：
   - 存放本机合法获取的真实测试样本与离线参考 WAV/SHA-256 基准清单（`manifest.json`）：
     - 公开标准参考样本：ETSI / Dolby 官方开发者公开测试流（如 [Dolby AC-4 Test Streams](https://ott.dolby.com/) / DASH-IF 公开测试流）、开源编解码器社区（如 FFmpeg FATE 公开 DTS 测试向量，仅取样本文件与校验哈希）；
     - 本机实测 QQ 样本：通过 Luma 已有的「下载当前歌曲」功能保存自己账号有权播放的 `4000` 与 `3000` 解密 `.mp4` 至 `checks/codec-vectors/local/`（绝不入库）。
   - 测试入口统一通过 `#[ignore]` + 环境变量 `LUMA_CODEC_VECTORS_DIR=E:\CodeX\LumaMusic\checks\codec-vectors` 显式运行（与 [`README.md`](../README.md) 中 `LUMA_TEST_DIR` 约定完全一致）。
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
| MIT / BSD / Apache-2.0 / ISC | 兼容 | 若引入 crate 或派生代码，必须在 `Cargo.lock` 与 `THIRD_PARTY_NOTICES.txt` 完整署名并附许可全文 |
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

1. **风险 1（最高）：QQ `3000`（`DT03`/`DTM3`）实际编码形态与预期不符**
   - *表现*：基于 `6.25 MiB` 样本推断其很可能是 DTS-UHD Profile 2（`dtsx`）或 DTS-HD LBR（`dtse`），而非无损 DTS-HD MA（`dtsh`/`dtsl`）。
   - *缓解*：把 **M0 样本容器探针** 作为绝对前置关卡，未看清真实 `stsd` FourCC 前不写一行 DTS DSP 代码；按探针结果动态重排 M4/M5/M6 顺序。
2. **风险 2（高）：AC-4 规范体量庞大（ETSI TS 103 190-1/-2 合计超千页），实现周期拉长**
   - *表现*：AC-4 同时包含多版本 TOC、ASF/SSF、A-CPL、A-SPX、Companding、A-JOC、ISF、EMDF 等十余个工具模块，且存在大量易错的变长位域与码本表。
   - *缓解*：严格坚持 **MVP 切片**——先只实现 M0 实测样本实际启用的 Profile 子集（例如 `bitstream_version == 2`、`fs_index == 1`、`frame_rate_index == 13`、基带 5.1 + A-SPX），把未命中的罕见广播特性（如多语言解说混音、22.2 声道、44.1 kHz 特殊帧率）显式返回 `UnsupportedFeature`，按需增量补齐；同时以 `OxideAV/oxideav-ac4`（MIT）和公开测试向量作为行为交叉核对基准。
3. **风险 3（高）：DTS:X 专有 MDA 动态对象元数据未完全公开**
   - *表现*：蓝光 DTS-HD MA 内嵌的 DTS:X MDA 动态对象部分缺乏完全公开的标准说明。
   - *缓解*：区分两种承载——对于 **DTS-UHD（`dtsx`）**，遵循公开的 ETSI TS 103 491 规范完整解码；对于 **DTS-HD MA（`dtsh`/`dtsl`）**，优先确保 Core + XLL 无损床层（含 5.1/7.1 及已知高度声道）100% 可播，不强求逆向未公开的专有 MDA 扩展。
4. **风险 4（中）：XLL 无损与 Core 残差叠加时的定点精度不一致**
   - *表现*：DTS-HD MA 的 XLL 编码的是“原始 PCM − 定点参考 Core”的残差；如果 Core QMF 用浮点计算，叠加 XLL 后会产生 1–2 LSB 的细微误差，无法达成 bit-exact。
   - *缓解*：在 M4 设计 `dts/core.rs` 时即区分定点子带状态或预留 `i32` 定点 QMF 路径，确保 M5 接入 XLL 时可达成逐比特精确重构。
5. **风险 5（中）：复杂空间渲染造成 CPU 占用过高影响 240 Hz 液态玻璃帧率**
   - *表现*：Luma 桌面空闲 CPU 预算极严（[`docs/verification-08.md`](verification-08.md) 实测约 0.44 核）。
   - *缓解*：双耳渲染坚持在 **QMF 子带域**完成（直接乘复数 HRTF 权重而非长时域 FIR 卷积），复用 `rustfft` 计算变换，并把单帧解码耗时纳入基准测试红线（48 kHz 下 < 1.5 ms/帧）。

### 8.3 未决问题清单（需在实施前拍板）

- [ ] **实测样本确认**：采集至少 3 首不同歌曲的 QQ `4000`（`D008`/`D0M8`）与 `3000`（`DT03`/`DTM3`）明文 `.mp4`，确认 `stsd` FourCC、`dac4`/`ddts`/`udts` 具体版本与启用的工具集（是否启用 A-SPX / A-CPL / A-JOC / LBR / Profile 2）。
- [ ] **输出模式 UI 入口**：是否在设置页「播放设备」或音质面板提供「空间音频输出：立体声 / 耳机双耳（Binaural）/ 多声道直通」开关？默认推荐 `StereoDownmix` 或 `BinauralHeadphone`？
- [ ] **E-AC-3（4300 `D005`）优先级**：是否将纯 Rust E-AC-3（ATSC A/52 Annex E）纳入 `crates/luma-codec` 后续里程碑，以最终彻底移除 [`src/transcode.rs`](../src/transcode.rs)？
- [ ] **是否允许零依赖之外复用 `oxideav-ac4`（MIT）作为初期对照/基准**：需确认产品定位是“100% 独立原创 Clean-Room”，还是允许在严守 MIT 署名条件下吸收/对照其部分纯 Rust 表定义以加速首版交付。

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

- 音频引擎与拒绝点：[`src/audio.rs`](../src/audio.rs)（`open_file` L821、`open_stream` L842、L876 报错、`prepare_stream` L883、`audio_format` L985、`CachedDecoder` L994、`play_progressive` L1066）
- QQ 音质码与流媒体：[`src/qq_phone_stream.rs`](../src/qq_phone_stream.rs)、[`src/qq_stream.rs`](../src/qq_stream.rs)、[`src/qq_native.rs`](../src/qq_native.rs)
- 渐进式共享缓冲：[`crates/luma-core/src/progressive.rs`](../crates/luma-core/src/progressive.rs)
- 本地外置转码路径：[`src/transcode.rs`](../src/transcode.rs)
- 许可与发布门禁：[`docs/qm-api-notices.md`](qm-api-notices.md)、[`tools/notices.py`](../tools/notices.py)、[`tools/package.py`](../tools/package.py)、[`docs/verification-08.md`](verification-08.md)
