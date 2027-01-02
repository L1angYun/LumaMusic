# Luma Music 0.11.5 验证记录

2027 年 1 月 2 日，Windows x64，Rust 1.100.0，[miuix-rs 2fee7ce](https://github.com/L1angYun/miuix-rs/tree/2fee7ce0b9ca8f0dbf605754ac9cd523d12eea10)，[qm-api-rs 0245f09](https://github.com/YAQMC/qm-api-rs/tree/0245f09606b559005835724e3af0a83b0afe5cb1)。0.11.4 的听歌上报、移动端登录与宽屏排版见[上一期记录](verification-17.md)。

## 改动

- 专辑封面呼吸移除（`src/immersive.rs`、`DESIGN.md`）：删除 `Reveal::breath`、`advance_breath` 与 `ALBUM_BREATH_*` 常量；封面不再跟随节拍或能量缩放，只保留播放/暂停约 0.36 秒的平滑缩放和分栏布局切换的封面位移。`AlbumGeometry` 不再单独维护 `shadow_art`。
- 沉浸场景预热（`src/immersive.rs`、`src/dxvisuals.rs`、`src/visuals.rs`、`DESIGN.md`）：正常进入沉浸时不再启动全部场景的 `luma-scenes` 后台预热。场景选择器、预览和诊断捕获仍会预热全部场景，因为缩略图与捕获检查需要完整 gallery。新增 `DxVisuals::pause_warm` / `Visuals::pause_warm`：封面进入/退出补间进行时，排队中的场景编译暂停，结束时恢复。此前每次正常进入都会由 `gallery` once 启动第二个场景线程，依次编译 9 个模式；在用户 0.11.3 录屏（`D:\Users\LiuYu\Videos\OBS\2027-01-02 18-02-35.mp4`）中，封面飞行约 9.6 秒处在 (934.5, 282) 附近冻结约 117ms，随后跳到下一进度。该录屏的 0.11.3 设置、本地/真实 QQ 流、60/240Hz 与 OBS 最小化/可见预览测试均未能让应用日志复现大于 30ms 的帧间隔；因此移除正常进入期间的全场景编译属于针对已观察到的后台编译竞争路径的修复，未把它描述为已逐帧复现的根因。
- 发布输入：`Cargo.toml`、`crates/luma-installer/Cargo.toml`、`crates/luma-installer/uninstaller/Cargo.toml` 与 `Cargo.lock` 本地包升到 0.11.5；`tools/package.py`、`tools/test_release_boundary.py` 收录 `docs/verification-18.md`；`README.md`、`docs/build.md`、`docs/platforms.md`、`docs/qm-api-notices.md`、`docs/qq-access.md` 同步版本与说明。

## 检查

- `cargo fmt --all -- --check`、`cargo check --offline --all-targets` 通过，0 warning。
- `cargo test --offline --workspace`：桌面应用 639 项通过、22 项跳过；`luma-core` 132 项通过；`luma-codec` 313 项通过、9 项跳过；合计 **1084 项通过、31 项跳过、0 失败**。0.11.4 中封面呼吸的单元测试随动效一同移除；其余宽屏布局、QQ 上报、慢速扫光与转场测试保持通过。
- `python -B tools/test_release_boundary.py` 10 项通过；`python -B tools/notices.py checks\tmp\notices-0115.txt` 输出 361 crates、254 distinct texts、42 shared references。
- Release 封面进出探针（1845×1185，D3D12，1500 帧，`--snapshot out_new2.png --sample-window --sample-player --sample-updates --observe 2 --frames 1500 --local --index 0`，本地 WAV + TTML + 真实封面）：`valid=true`、`frames=1500`、`enter_frames=44`、`shown=706`、`exit_frames=34`、`returned=466`、`flashes=0`、`blank_frames=0`、`max_mean_diff=8.1240`、`max_luma_step=2.5965`、`max_near_black=0.001786`；`updates Some(Stats { frames: 481, p50: Some(4.17ms), p95: Some(5.2711ms), max: Some(6.7662ms), duplicate_ratio: 0.0 })`、`observed_ms=2003`、`readback_ms=10603`、`max_readback_ms=47.336`。探针走诊断捕获路径，仍按原方式预热全部场景，因此它验证了转场与布局未回归，而不是正常路径的预热门控。
- 安装器 E2E（`checks/installer-test/e2e.ps1 -Setup checks/release-0.11.5/LumaMusic-0.11.5-windows-x64-setup.exe`）：47 项检查通过、失败 0 项。静默安装与 LumaData 迁移、覆盖升级保留数据、文件占用回滚、默认卸载保留数据、重装后彻底卸载、注册表/快捷方式清理与无 LumaUninstall 残留均通过。测试前备份了本机 0.11.4 的开始菜单/桌面快捷方式与卸载注册表项，测试后原样恢复并核对字段一致。

## 实测数据

| 0.11.5 真实窗口探针 | 数值 |
| --- | ---: |
| 渲染后端 / 窗口 | Direct3D 12 / 1845×1185 |
| 有效过渡 | `valid=true`（进入 44 帧、显示 706 帧、退出 34 帧、返回 466 帧） |
| 白闪 / 空白帧 | 0 / 0 |
| 最大窗口均值差异 / 最大 luma 步进 | 8.12 / 2.60 |
| 更新节奏 | 481 帧 / 2003 ms（约 240 Hz） |
| CPU 帧耗时 p50 / p95 / max | 4.17 / 5.27 / 6.77 ms |
| 探针读回总耗时 / 最大单次 | 10603 ms / 47.34 ms |

- 0.11.3 的 18:02 录屏（4K 120fps HEVC HDR）逐帧跟踪：封面约 9.550–9.592s 位于源位置 (1098.5, 304.5)、71×73；约 9.708–9.825s 停在 (934.5, 282.0)、125×128（约 117ms）；9.833s 跳到 149×154，9.917s 达到 174×180。静止段是整窗而非仅模板失配，后续有明确的全窗亮度与位置跳变。
- 正常生产路径的进入阶段不再调用 `gallery` 预热线程；`src/immersive.rs` 仅在 `capturing || preview_picker || scene_picker::is_open(ctx)` 时传入 `all=true`。`pause_warm` 在 `reveal.lifting()` 时暂停 worker 的下一次队列检查，不打断已经在执行的 D3DCompile。

## 未验证

- **0.11.5 的 117ms 中段冻结未在真实 QQ 音乐 + OBS 录屏条件下复测**：本次验证期间运行 0.11.3/0.11.4 的隔离 QQ 流、本地 WAV、60Hz/240Hz、OBS 最小化与可见预览时，应用日志均未出现 deep 期间大于 30ms 帧间隔；因此未能取得“修复前能复现、修复后消失”的 A/B 视频。需要在实际使用中重新录制确认。
- 0.11.4 新增的 QQ 听歌时长上报与移动端设备身份仍未做有效登录后的时长增量/设备列表核对；本机 0.11.4 已保存新登录，但本轮重点是封面动效，未执行隐私接口检查。旧版“电脑版”设备记录也不会自动改名。
- 宽屏 QQ 页的真实推荐数据 4K 全屏截图、慢速扫光在线上 QQ 歌词弱网下的表现、其它 GPU/DPI 比例未人工长测；安装程序仍未签名，未运行 Clippy。
