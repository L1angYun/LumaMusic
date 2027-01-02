# Luma Music 0.11.1 验证记录

2027 年 1 月 2 日，Windows x64，Rust 1.100.0，[miuix-rs 2fee7ce](https://github.com/L1angYun/miuix-rs/tree/2fee7ce0b9ca8f0dbf605754ac9cd523d12eea10)，[qm-api-rs 0245f09](https://github.com/YAQMC/qm-api-rs/tree/0245f09606b559005835724e3af0a83b0afe5cb1)。0.11.0 的 QQ 音质、5.1 下混与 GPU 液态玻璃改动见[上期记录](verification-13.md)。

## 改动

- 沉浸歌词连续动效（`src/karaoke.rs`、`src/immersive.rs`、`src/app.rs`、`src/player.rs`、`src/design.rs`、`src/glass.rs`）：换曲时把当前可见歌词行转入零拷贝 `Departing` 残影层，封面、曲名和歌手与背景同拍交叉淡变，等新歌词到达后错峰渐入，不再在后台读盘期间闪空右栏；远距 seek 与换曲改用残影离场加新段入场，目标行在上一帧可视区内时按屏坐标平滑滑行。歌词与播放队列改为交叉溶解并带轻微横向位移，场景模式队列浮窗滑入滑出；收起/展开歌词分栏改用独立滑入曲线，`glass::paint_crystal` 的填充、边缘高光和投影统一响应 `ui.opacity()`，消除中点黑屏与玻璃按钮残影。
- 歌词阅读细节（`src/karaoke.rs`、`src/design.rs`）：暂停/恢复时未唱区底亮与扫光软边连续插值；逐行非对称焦点能量驱动景深解除、轻微左中缩放和译文/罗马音滞后亮起；滚轮浏览与自动跟随改为平滑变焦（Rack-Focus）；间奏/前奏等待点的槽位高度连续收放并锁存淡出，三点加入克制呼吸与音频响应；拖动进度条时显示星蓝目标句锚条，播放封面加入极轻节拍呼吸。用户滚动/拖拽会立即接管镜头；减弱动态或窗口失焦时停用位移、缩放、模糊、错峰和呼吸，只保留极短淡变或即时落位。
- 动效令牌（`src/design.rs`、`DESIGN.md`）：“潮汐聚焦”语言新增 `MOTION_LYRIC_FOCUS_IN 0.085s`、`FOCUS_OUT 0.145s`、`LYRIC_PLAY 0.20s`、`LYRIC_BROWSE 0.22s`、`LYRIC_SWAP 0.24s`、`COVER_FADE 0.26s`、`PANEL_SWAP 0.24s`；`EMPHASIS_FLOOR`、`EMPHASIS_SCALE` 与单 Mesh 光晕保持原值，非活动行继续共享 `Arc<Row>` 零拷贝。
- 发布输入：`Cargo.toml`、`crates/luma-installer/Cargo.toml`、`crates/luma-installer/uninstaller/Cargo.toml` 与 `Cargo.lock` 升到 0.11.1；`tools/package.py`、`tools/test_release_boundary.py` 收录 `docs/verification-14.md`；`README.md`、`docs/build.md`、`docs/platforms.md`、`docs/qm-api-notices.md`、`docs/qq-access.md` 同步版本与说明。

## 检查

- `cargo fmt --all -- --check`、`cargo check --offline --all-targets` 通过，`luma-music` 0 warning。
- `cargo test --offline --workspace`：桌面应用 624 项通过、22 项跳过；`luma-core` 132 项通过；`luma-codec` 313 项通过、9 项跳过；合计 1069 项通过、31 项跳过、0 失败。较 0.11.0 新增 7 项动效单测（缓动端点、飞行中打断连续性、换曲重基准、减弱动态降级、用户滚动接管、交叉过渡与节拍阻尼）。
- `python -B tools/test_release_boundary.py` 10 项全部通过；`python -B tools/notices.py` 与发布包 `THIRD_PARTY_NOTICES.txt` 一致。
- 0.11.1 打包脚本离线生成 `LumaMusic-0.11.1-windows-x64.zip`、安装程序、源码包与 `SHA256SUMS.txt`；安装器端到端测试在临时目录完成安装、升级保留数据、占用回滚、卸载保留/删除数据与重装，未触碰用户已安装的 0.11.0（测试前备份，测试后恢复快捷方式与注册表）。
- 真窗口动效基准（隔离沙盒，`Release` 构建，30 首合成曲库、18 秒本地音频夹具与极光测试壁纸，`--local --sample-updates --observe 1`）：修改前后各录制 11/12 组多帧连拍和 7 组 30/60/120Hz、减弱动态与场景快照；修改后 12 组连拍与 7 组快照全部 `valid=true`、`resizes=0`、`flashes=0`、`blank_frames=0`、`brightness_pulses=0`。逐张目检换曲、远距 seek、歌词↔队列、收起分栏、暂停恢复、逐字 TTML 与场景切换，确认过去 10 类单帧硬切/闪空不再出现。基准脚本、截图与原始数据位于 `checks/tmp/agy-immersive-shots/`，收尾时清理。

## 实测数据

| 真窗口场景（1 秒窗口） | 0.11.0 | 0.11.1 | 说明 |
| --- | ---: | ---: | --- |
| 60Hz 逐字歌词，40 帧 | 16 帧 / 270 ms / 峰值 43.92 ms | 16 帧 / 315 ms / 峰值 45.30 ms | 稳态无额外空闲重绘，单帧均耗约 7.8 ms |
| 30Hz 逐字歌词，25 帧 | 171 ms / 峰值 42.01 ms | 17 帧 / 184 ms / 峰值 39.22 ms | 峰值回读下降 |
| 120Hz 逐字歌词，40 帧 | 16 帧 / 250 ms / 峰值 35.30 ms | 17 帧 / 285 ms / 峰值 39.68 ms | 单帧约 7.1 ms，无丢帧 |
| 减弱动态 | 17 帧 / 148 ms / 峰值 42.30 ms | 16 帧 / 166 ms / 峰值 47.70 ms | `max_luma_step=0.0006`，无多余动态 |
| 逐行 LRC，30 帧 | 16 帧 / 205 ms / 峰值 40.08 ms | 16 帧 / 218 ms / 峰值 47.22 ms | 稳态开销持平 |
| 涟漪场景，20 帧 | 16 帧 / 175 ms / 峰值 74.74 ms | 15 帧 / 147 ms / 峰值 38.43 ms | 峰值回读明显下降 |
| 场景选择器，20 帧 | `readback 180 ms` / 峰值 69.84 ms | 16 帧 / 168 ms / 峰值 39.93 ms | 缩略图稳态稳定 |

| 动效修复 | 0.11.1 结果 |
| --- | --- |
| 换曲 | 封面约 260 ms 交叉淡变、曲名/歌手约 200 ms 交叉，旧歌词残影离场，新歌词错峰入场；右栏不再闪空 |
| 进度跳转 | 可见区内目标行平滑滑行；远距跳转残影淡出约 150 ms 加错峰入场约 240 ms，不再高速飞掠数十行 |
| 歌词↔队列、分栏显隐 | 右列约 240 ms 交叉溶解带轻位移；分栏独立滑入，玻璃按钮随淡变一起退场 |
| 自然逐字/逐行 | 焦点能量 0.085 s 入 / 0.145 s 出，译文/罗马音滞后约 80 ms；当前句保持锐利 |
| 暂停/恢复、浏览/跟随 | 未唱底亮与扫光软边约 0.20 s 连续；浏览约 0.22 s 变焦，滚轮/拖拽即时接管 |
| 等待点、场景切换 | 等待槽位连续收放不再上跳；场景 UI 重叠交叉溶解，中点不断档 |

## 未验证

- 在线 QQ 音乐弱网晚到 TTML/QRC 歌词的时序未连网实测；代码路径由 `cue()` 的跨源残影逻辑与单测覆盖。
- 多显示器不同刷新率（如 60Hz 副屏与高刷主屏）、实体触摸板双指惯性、手动快速拖拽缩放的观感未做人工长测；30/60/120Hz、减弱动态与失焦降级已覆盖。
- 安装程序与卸载程序只在本机 Windows x64 验证，未签名，Windows SmartScreen 会提示；未运行 Clippy（当前工具链未安装 `cargo-clippy`）。
