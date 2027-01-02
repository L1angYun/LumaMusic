# Luma Music 0.11.0 验证记录

2027 年 1 月 2 日，Windows x64，Rust 1.100.0，[miuix-rs 2fee7ce](https://github.com/L1angYun/miuix-rs/tree/2fee7ce0b9ca8f0dbf605754ac9cd523d12eea10)，[qm-api-rs 0245f09](https://github.com/YAQMC/qm-api-rs/tree/0245f09606b559005835724e3af0a83b0afe5cb1)。0.10.0 关于 QQ 640 kbps OGG 人声轨的归因已在[上期记录](verification-12.md)末尾更正。

## 改动

- QQ 640 kbps OGG 人声修复（`src/qq_phone_stream.rs`、`src/audio.rs`）：对照 QQ 音乐 21.0.7.8 反编译结果，`e.A(SongInfo, 640)` → `SongInfo.k5()` → `BasicSongPro.v2()` 确实读取 `vs[9]`，`5300` 也读取 `vs[29]`；恢复 `640 → vs[9]` 并补上 `5300 → vs[29]`，其余档位保持 `5500 → vs[3]`、`5200 → vs[24]`、`3000 → vs[30]`、`4500 → vs[29]`、`5000 → vs[4]`、`4000/4100/4200/4300 → vs[35]`。真正原因是 QQ 的 640 kbps OGG 为四声道（前两声道近似干声/人声，后两声道为含低频与完整伴奏的立体声混音），Rodio 把四声道转为立体声时丢弃了后两声道。`src/audio.rs` 新增 `QuadStemSource`（`MediaDecoder::RodioStems`），按 `L,R + BL,BR` 逐帧求和为立体声并委托定位、时长与采样率；`open_rodio` 改为按解码声道数选择折叠路径，不再依赖文件扩展名。
- 5.1 立体声下混（`src/audio.rs`）：新增 `SurroundDownmixSource`（`MediaDecoder::RodioSurround`）。六声道 `FL,FR,FC,LFE,BL,BR` 按 ITU-R BS.775 折叠为 `L = FL + 0.7071 × (FC + BL)`、`R = FR + 0.7071 × (FC + BR)`，LFE 不混入；1–5 秒的 48 kHz 5.1 FLAC 实测输出 48 kHz 双声道，左右均值与公式一致。
- QQ 音质菜单与提示（`src/qq_native.rs`、`src/qq_phone_stream.rs`、`src/qq_transport.rs`）：HQ高品质 纳入 640 kbps OGG，`Quality::High` 的 `covers_code`、`formats`、候选顺序与 `actual` 同步；音质面板为 SQ无损/Hi-Res 标 `VIP`，为 NAC、5.1、臻品音质2.0、臻品全景声、臻品母带、杜比全景声、黑胶、360 Reality Audio、DTS:X 标 `SVIP`，底部说明以账号实际权益为准。实际解析失败时区分「登录已过期」「会员专享」「当前账号暂时无法播放」「当前曲目没有该音质」；登录过期不再回退到旧链路而掩盖原因；累计鉴权错误后优先报告过期。修正 Android 明文 vkey 请求的模块名（`music.vkey.GetVkey`）；网络回退只按候选前缀尝试，不把账号限制写成「播放器不支持编码」。`docs/qqmusic.md`、`docs/qq-access.md` 同步。
- 前端液态玻璃与性能（`src/glass.rs`、新增 `src/glass.wgsl` / `src/glass.glsl` / `src/glass_gpu.rs`、`src/background.rs`、`src/app.rs` 等）：重做 GPU 液态玻璃引擎，Direct3D 12（wgpu）与 OpenGL（glow 离屏 FBO）使用同一套 3 级可分离高斯模糊（Nyquist 安全级联步长）、宽域环境漫反射、弯月面折射/色散、菲涅尔双侧边缘高光与接地投影；直接复用 `miuix::MATERIAL_WGSL` 与玻璃 SDF/阴影定义，`vendor/miuix` 未改。自定义壁纸按背景 id 与屏幕区域缓存预模糊画布；队列抽屉改为实时折射；独立桌面歌词窗口接入无外投影 GPU 玻璃；背板按内容签名脏检测复用，静止时停止重绘。
- 前端卡顿热路径与其他 UE/UX（`src/dxvisuals.rs`、`src/visuals.rs`、`src/karaoke.rs`、`src/immersive.rs`、`src/player.rs`、`src/lyric_overlay.rs`、`src/shell.rs`、`src/design.rs`、`src/output_settings.rs`、`src/qqview.rs`、`src/qq_ranks.rs`、`src/qq_account.rs` 等）：Hero 着色器后台优先预热，未就绪时首帧使用即时渐变回退；逐字歌词静态行共享 `Arc<Row>`，16 方向光晕合并为单个 `Mesh`（保留原发光强度与缩放）；沉浸封面阴影、Dock 环境光网格、桌面歌词光照扇与基础排版跨帧缓存；分段控件补上可见轨道与无玻璃降级；原生设备下拉框与各弹出菜单统一为 Miuix Token 组件；补齐榜单/账号/沉浸/QQ 控件焦点环与状态视图；侧栏到 Dock 改为连续渐变。`DESIGN.md` 同步新玻璃光学参数与管线说明。
- 发布输入：`Cargo.toml`、`crates/luma-installer/Cargo.toml`、`crates/luma-installer/uninstaller/Cargo.toml` 与 `Cargo.lock` 升到 0.11.0；`tools/package.py`、`tools/test_release_boundary.py` 收录 `glass_gpu.rs`、`glass.wgsl`、`glass.glsl` 与 `docs/verification-13.md`；`README.md`、`docs/build.md`、`docs/platforms.md`、`docs/qm-api-notices.md`、`docs/qq-access.md` 同步版本与说明；`docs/verification-12.md` 追加更正说明。

## 检查

- `cargo fmt --all -- --check`、`cargo check --offline --all-targets` 通过。
- `cargo test --offline --workspace`：桌面应用 617 项通过、22 项跳过；`luma-core` 132 项通过；`luma-codec` 313 项通过、9 项跳过；合计 1062 项通过、31 项跳过、0 失败。
- `python -B tools/test_release_boundary.py` 10 项全部通过；`python -B tools/notices.py` 与发布包 `THIRD_PARTY_NOTICES.txt` 一致。
- 0.11.0 打包脚本离线生成 `LumaMusic-0.11.0-windows-x64.zip`、安装程序、源码包与 `SHA256SUMS.txt`；安装器端到端测试在临时目录完成安装、升级保留数据、占用回滚、卸载保留/删除数据与重装，未触碰用户已安装的 0.10.0（测试后恢复备份的快捷方式与注册表）。
- 唤醒的本地音频检查（`checks/tmp` 临时向量，测试后清理）：真实 QQ 640 kbps OGG（`000Mbfo5079fwe`，Auto，19.54 秒取链）经完整在线解析、内存解密流与 `audio::open_stream` 得到 `extension=ogg`、`MediaDecoder::RodioStems`、44.1 kHz 双声道，峰值 0.926272、RMS 0.220841；5.1 FLAC 经 `MediaDecoder::RodioSurround` 得到 48 kHz 双声道，左/右均值 0.6656853 / 0.8363959；`QuadStemSource` 的合并、定位清空暂存与残帧丢弃有 3 项单测。
- 前端真机基准（隔离沙盒 `Release` 构建、30 首合成曲库、18 秒本地音频夹具、极光测试壁纸，`--local --sample-updates --observe 1`）：13 个场景 / 16 张截图全部 `valid=true`、`flashes=0`、`blank_frames=0`；DX12 与 OpenGL 截图的模糊、折射与边缘高光一致，无网格纹或多影重影。基准脚本、截图与原始数据位于 `checks/tmp/agy-shots/`，收尾时清理。

## 实测数据

| 项目 | 0.10.0 基线 | 0.11.0 | 说明 |
| --- | ---: | ---: | --- |
| 自定义壁纸 + 设置页，1 秒静止窗口更新帧 | 80 | 7 | 空闲重绘 −91.3%，峰值回读 55.06 → 33.56 ms；观察期尾帧后完全休眠 |
| 自定义壁纸 + 队列，1 秒静止窗口更新帧 | 61 | 8 | 空闲重绘 −86.9%，峰值回读 58.08 → 34.34 ms；队列升级为实时折射玻璃 |
| 自定义壁纸 + 主页，1 秒静止窗口更新帧 | 15 | 7 | 首采就绪帧 34 → 19 |
| 主页 40 帧回读总量 / 峰值 | 407 / 64.61 ms | 234 / 33.18 ms | −42.5% / −48.6% |
| 设置页 20 帧回读总量 / 峰值 | 190 / 43.56 ms | 132 / 31.61 ms | −30.5% / −27.4% |
| QQ 页 20 帧回读总量 / 峰值 | 171 / 44.81 ms | 141 / 36.14 ms | −17.5%，启动就绪提前 9 帧 |
| 队列 20 帧回读总量 / 峰值 | 179 / 42.85 ms | 130 / 33.55 ms | −27.4% |
| 沉浸播放 30 帧回读总量 / 峰值 | 209 / 39.35 ms | 168 / 31.39 ms | −19.6% / −20.2% |
| OpenGL 后端口径 | 单 pass 有重影 | 3-pass 离屏 FBO | 15 帧 `p50=1.41 ms`、峰值 16.73 ms，与 DX12 对齐 |

| QQ 音质实测 | 结果 |
| --- | --- |
| 免费曲目「无中生有」「使一颗心免于哀伤」 Auto | 解析为 SQ无损 FLAC 700（48 kHz 双声道），不落到 640 OGG |
| 付费曲目 Lose My Mind、Checklist、晴天、普通朋友、Lose Control Auto | 解析为 HQ高品质 Ogg 640；五首新旧下载文件逐字节一致，均为 4 声道 OGG |
| 当前保存的登录凭据 | 平台 `check_expired=true`，刷新返回 104400；账号 VIP 字段全 0（登录过期时无法据此判断真实权益）。选 5.1/臻品母带等且平台可提供编码时，现在提示「QQ 音乐登录已过期，请重新登录，已使用…」；DTS:X 直接提示登录已过期 |
| 恢复 `640 → vs[9]` 后取链 | 7 首 Auto 均成功；640 流经 `QuadStemSource` 混合后为 44.1 kHz 双声道，不再只剩前两声道 |

## 未验证

- 当前保存的 QQ 音乐凭据已过期，无法取得 5.1、臻品全景声、臻品母带、杜比全景声、DTS:X 等高阶音源；这些档位的实际账号权益、在线取链与真实多声道解码未在有效登录下复测。用户重新扫码登录后仍需按实际会员等级确认。
- 5200（7.1.4）/5300（916）等空间音质的多声道布局未取到样本；本次只验证了 4 声道 640 OGG 与 5.1 FLAC 的立体声折叠。其他 4/6 声道源走同一逻辑，超过 6 声道时 Rodio 仍会丢弃多出的声道，未纳入本次修复。
- 前端基准在后台窗口模式下完成，未测试前台手动拖拽缩放、最小化恢复、跨 DPI/多显示器移动、真实桌面歌词浮窗拖动与真实声卡扬声器听感；截图已人工检查主页 Dock、设置、队列、QQ 页、紧凑布局与 OpenGL Dock。
- 安装程序与卸载程序只在本机 Windows x64 验证，未签名，Windows SmartScreen 会提示；未运行 Clippy（当前工具链未安装 `cargo-clippy`）。
