# Luma Music 0.11.4 验证记录

2027 年 1 月 2 日，Windows x64，Rust 1.100.0，[miuix-rs 2fee7ce](https://github.com/L1angYun/miuix-rs/tree/2fee7ce0b9ca8f0dbf605754ac9cd523d12eea10)，[qm-api-rs 0245f09](https://github.com/YAQMC/qm-api-rs/tree/0245f09606b559005835724e3af0a83b0afe5cb1)。0.11.3 的柔和歌词动效见[上一期记录](verification-16.md)。

## 改动

- QQ 听歌时长上报（新文件 `src/qq_report.rs`，接入 `src/app.rs`、`src/qq_native.rs`、`src/qq_transport.rs`、`src/main.rs`）：用播放时钟 `clock::Ledger` 返回的真实播放增量累计时长，忽略暂停、seek 与缓冲回退；在切歌、自然结束、定时停止或退出时把整秒数交给后台线程，经 SDK `PlayReportApi::report_play_duration` 提交到 `https://stat6.y.qq.com/android/fcgi-bin/imusic_tj`。`Tracker` 每次最多累计 86400 秒，延迟的 UI tick 保留完整增量，退出时最多等待 1.5 秒让在途上报完成；上报线程不阻塞播放。`Recording` 新增 `song_id`、`singer_id`、`co_singer`、`song_type`，音频源就绪时从解析出的 URL 取出 `vkey`（只保留这个短期参数，不保留 URL）。
- 设备身份（`src/qq_native.rs`）：`LoginMethod::Music` 的扫码入口从 PC 类型改为 SDK 的移动端类型 `QRLoginType::Mobile`，二维码与轮询使用 Android 版本配置（`wait_for_music`）；界面提示仍为用手机 QQ 音乐扫一扫。SDK 的 `get_mobile_qr()` 使用 `get_mqtt_qr(QRLoginType::Mobile, Platform::Android)`，与此前 `get_pc_qr()` 的 `ct=19/cv=2201` 会话身份不同。旧的电脑端登录记录不会自动改名，需要在 QQ 音乐设备管理中手动移除。
- 宽屏 QQ 页排版（`src/qqview.rs`、`src/qq_phone.rs`、`DESIGN.md`）：QQ 页内容最大宽改为 1840 并居中（`page_rect`）；推荐、专属、歌单与播客网格使用 `columns_for(width, target, gap, min, max)` 按可用宽度增列，上限 `GRID_COLUMNS_MAX = 9`。默认窗口（约 1230 逻辑宽，内容约 935）保持 4 列；4K 全屏的逻辑宽 2560 下页面限宽 1840，推荐网格 9 列，每张推荐卡约 194 逻辑宽，不再把四张卡拉成整屏海报。
- 封面进出与呼吸（`src/app.rs`、`src/immersive.rs`、`DESIGN.md`）：进入/退出沉浸时桌面页不再在首帧直接消失，`app.rs` 在 `reveal` 未完成时同时绘制桌面底层，`immersive.rs` 以 `reveal` 作为场景覆盖率并与桌面交叉溶解。进入期间右栏界面使用 `chrome * reveal` 线性显现（退出仍用 `reveal²`），避免封面到达后内容还需等待二次曲线。封面节拍抽动改为极慢的呼吸：`ALBUM_BREATH_GAIN = 0.012`、冲刺/回落时间常数 0.50/0.85 秒、变化速度上限 0.65/秒，目标为 `0.45 * beat + 0.55 * energy`；`advance_breath` 仅请求重绘不改变布局。阴影使用不含呼吸的 `shadow_art` 计算并缓存，呼吸不会触发每帧/每次微变重建阴影网格。
- 慢速逐字扫光（`src/karaoke.rs`、`DESIGN.md`，由 agy 在隔离工作区实现并由 lead 复核）：新增 `word_slowness(duration, chars, known)`，单字耗时 0.45 秒/字以下保持 0，1.45 秒/字以上达到 1；长词辅助通道 0.85 秒起、2 秒满。慢词经 0.35 秒延迟、0.60 秒 `smootherstep` 充能后，在保留 0.11.3 宽柔边（`SWEEP_SOFTNESS_BASE` 1.48 + 0.34 呼吸）的同时混入 0.40 柔边的亮核（`SWEEP_SLOW_CORE_MIX` 0.68），增强单 Mesh 双环光晕并叠加已唱前缀的柔和流动；快词路径完全不变。慢词尾辉延长 0.10 秒，跨词与停顿连续；减弱动态下关闭附加核心、光晕与缩放。
- 发布输入：`Cargo.toml`、`crates/luma-installer/Cargo.toml`、`crates/luma-installer/uninstaller/Cargo.toml` 与 `Cargo.lock` 本地包升到 0.11.4；`tools/package.py`、`tools/test_release_boundary.py` 收录 `docs/verification-17.md`；`README.md`、`docs/build.md`、`docs/platforms.md`、`docs/qm-api-notices.md`、`docs/qq-access.md`、`docs/qqmusic.md` 同步版本与说明。

## 检查

- `cargo fmt --all -- --check`、`cargo check --offline --all-targets` 通过，`luma-music` 0 warning。
- `cargo test --offline --workspace`：桌面应用 640 项通过、22 项跳过；`luma-core` 132 项通过；`luma-codec` 313 项通过、9 项跳过；合计 **1085 项通过、31 项跳过、0 失败**。新增覆盖：QQ 上报整秒累计、切歌/自然结束/退出提交、暂停与短播放不计、延迟 UI tick 保留完整增量、`vkey` 仅从 URL 提取、超长上报字段按字符边界截断、移动端扫码入口、宽屏 9 列与 1840 居中、封面缓慢呼吸在 60 Hz 单帧变化上限与减弱动态、慢词增强与快词零增强。
- `python -B tools/test_release_boundary.py` 10 项全部通过；`python -B tools/notices.py` 生成 361 个 crates、254 份不同许可文本、42 处共享引用，与发布包 `THIRD_PARTY_NOTICES.txt` 一致。
- 移动端二维码构造探针（临时 ignored 测试，验证后已删除）：`probe mobile_qr=type=mobile bytes=434`，SDK 返回移动端二维码对象并成功编码为 PNG。没有执行扫码与登录后的隐私/设备接口。
- 封面进出真实窗口探针（Release 构建，1845×1185，D3D12，240 Hz 输出，本地 WAV + TTML + 512×512 真实封面，600 帧，`--snapshot out7.png --sample-window --sample-player --sample-updates --observe 2 --local --index 0`）：`valid=true`、`frames=600`、`enter_frames=51`、`shown=249`、`exit_frames=39`、`returned=161`、`flashes=0`、`blank_frames=0`、`max_mean_diff=8.4911`、`max_luma_step=2.4367`、`max_near_black=0.002172`；`updates Some(Stats { frames: 481, p50: 4.1507ms, p95: 4.494ms, max: 5.6746ms, duplicate_ratio: 0.0 })`，`observed_ms=2003`，`readback_ms=3642`、`max_readback_ms=31.689`（读回为诊断统计，不属于正常帧预算）。
- 慢速扫光前后实测（agy 隔离沙盒，1845×1185 D3D12，本地 WAV 与 TTML，逐帧 filmstrip）：2.20 秒长音「慢」在约 3970 ms 的亮笔画（`>180` luma）由 329 px 增至 666 px（+102%），约 4200 ms 由 611 px 增至 1058 px（+73%）；慢句宽外环峰值 16.30 → 19.94 luma，左右梯度峰值 29.84 → 31.63 luma；快词宽度保持 583..583 px、光晕 28.95 → 27.31 luma；词交接/暂停前沿回退保持 0。原始指标与截图由 agy 报告，lead 复核了代码与测试结果；测试后由 lead 清理。
- 安装器 E2E（`checks/installer-test/e2e.ps1 -Setup checks/release-0.11.4/LumaMusic-0.11.4-windows-x64-setup.exe`）：47 项检查通过、失败 0 项。静默安装与 LumaData 迁移、覆盖升级保留数据、文件占用回滚、默认卸载保留数据、重装后彻底卸载、注册表/快捷方式清理与无 LumaUninstall 残留均通过。测试前备份了本机 0.11.3 的开始菜单/桌面快捷方式与卸载注册表项，测试后原样恢复并核对哈希与字段一致。

## 实测数据

| 真实窗口进出探针（0.11.4） | 数值 |
| --- | ---: |
| 渲染后端 / 窗口 | Direct3D 12 / 1845×1185 |
| 有效过渡 | `valid=true`（进入 51 帧、显示 249 帧、退出 39 帧、返回 161 帧） |
| 白闪 / 空白帧 | 0 / 0 |
| 最大窗口均值差异 / 最大 luma 步进 | 8.49 / 2.44 |
| 更新节奏 | 481 帧 / 2003 ms（约 240 Hz） |
| CPU 帧耗时 p50 / p95 / max | 4.15 / 4.49 / 5.67 ms |
| 探针读回总耗时 / 最大单次 | 3642 ms / 31.69 ms |

| 慢词观感（agy 实测） | 0.11.3 | 0.11.4 | 变化 |
| --- | ---: | ---: | ---: |
| 2.2s 长音早期亮笔画（t≈3970ms） | 329 px | 666 px | +102% |
| 2.2s 长音中前期亮笔画（t≈4200ms） | 611 px | 1058 px | +73% |
| 慢句宽外环峰值 | 16.30 luma | 19.94 luma | 更宽润 |
| 慢句左右梯度峰值 | 29.84 luma | 31.63 luma | 边界更清晰 |
| 快词行宽 / 光晕 | 583 px / 28.95 luma | 583 px / 27.31 luma | 快词路径不变 |

- 封面呼吸变化率：`ALBUM_BREATH_GAIN = 0.012`，在 60 Hz 单帧最多变化 0.0108 归一化值，即约 0.013% 缩放；240 Hz 下为其四分之一。视觉上只剩约 1.2% 的缓慢呼吸，不再出现 0.11.3 每拍快速缩放。
- 宽屏网格：`columns_for(520, 190, 8, 3, 9)=3`、`884→4`、`1230→6`、`1840→9`、`2560 / target 175 / gap 12→9`；1840 宽、9 列、gap 12 时单卡约 193.8 逻辑宽。
- 播放时长上报不写入任何本地文件；`Meta` 只包含曲目 ID、歌手 ID/名、时长与短期 `vkey`，失败仅返回简短错误文本，不打印凭证或 URL。

## 未验证

- **真实 QQ 听歌时长累计、上报成功与设备管理名称尚未在有效登录下实测**：本机保存的 DPAPI 登录凭据与 `%USERPROFILE%\.qqmusic-core\credential.json` 都已被判定过期（`check_expired=true`，`get_overview/get_listen_time/get_listening_device_list_for` 均返回 Auth）。因此无法证明 `imusic_tj` 的这条请求会被后台计入听歌时长/好友榜/年度总结，也无法确认 QQ 音乐设备管理实际显示为手机设备；需要用户在新版中用「QQ 音乐 App 扫码」重新登录后实测。微信、QQ、QQ 音乐 App 三种扫码流程未逐一实扫。
- 宽屏 QQ 页仅由单元测试验证列数与居中几何；本机失效登录下没有带真实推荐数据的 4K 全屏截图。默认搜索落地页在 1845×1185 快照中正常，但推荐卡、歌单、播客的 4K 实际渲染仍需登录后目检。
- 慢速扫光的逐帧数据来自 agy 本地 WAV/TTML 隔离沙盒，未在线上 QQ 歌词的弱网晚到/逐字时钟下长测；240 Hz 物理显示器、多显示器、其它 GPU/DPI 比例的主观观感未做人工复核。
- 安装程序与卸载程序只在 Windows x64 验证、未签名；未运行 Clippy（当前工具链未安装 `cargo-clippy`）。
