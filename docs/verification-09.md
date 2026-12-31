# Luma Music 0.9.0 验证记录

2026 年 12 月 31 日，Windows x64，Rust 1.100.0，[miuix-rs 90c0571](https://github.com/L1angYun/miuix-rs/tree/90c0571827b78b6df38b181f38eeec4799c659c4)，[qm-api-rs 0245f09](https://github.com/YAQMC/qm-api-rs/tree/0245f09606b559005835724e3af0a83b0afe5cb1)。

## 改动

- 封面进出沉浸：揭示动画改为标准曲线 `cubic-bezier(0.4, 0, 0.2, 1)`（进入 0.34 秒、退出 0.26 秒），任意时刻可反向并从屏幕当前值继续；进入阶段由沉浸场景单独覆盖整帧，不再叠画桌面场景，退出阶段桌面留在下方与场景交叉淡出；首页 hero 封面悬停左移改为 0.24 秒 smoothstep。
- 悬浮 dock 玻璃：miuix-rs 新增 `PendingBackdrop` / `PendingGlass`（`backdrop/software.rs` 与 `glass_effect/request.rs`），把背景捕获留在界面线程、模糊与折射放到后台线程，渲染完成后以 GPU 纹理落地；静止后的全画质精修不再占用界面帧，返回沉浸过渡结束前冻结精修。运动密度 `DOCK_GLASS_MOTION_DENSITY` 0.20→0.17，全画质 `DOCK_GLASS_DENSITY` 0.5→0.35→0.28，录制区收缩为 dock 岛左右 48 px 余量、底部 144 px 高。
- QQ 音乐页与曲库风格统一：页标题 28 Bold，操作胶囊高 36 且账号按钮改为暗色普通胶囊，间距 8；分区标签改用设置页同款 `GlassTabRow` 分段玻璃滑轨（推荐/搜索/排行榜/本机歌单，宽 `min(页面宽, 384)`），每日推荐、我的歌单 91×34 贴右；推荐模块标题 20 Bold + 13 `mist` 说明内联，播放全部 106×34；推荐流与歌单详情歌曲行改为曲库行布局（38 封面、序号悬停/播放中变播放图标、15 Medium 曲名、歌手/专辑分列或窄宽两行堆叠、13 时长、⋮ 菜单），移除行内「播放」文字提示。搜索结果行保留找歌词、云端收藏等专属操作。
- 文档：新增 `docs/decoders.md`（自研 AC-4 / DTS 解码器设计，未改源码）；`DESIGN.md` 同步新的动效曲线、玻璃令牌与 QQ 音乐页排版。

## 检查

- `cargo fmt --check` 通过。
- `cargo test --offline`：共享核心 `luma-core` 132 项通过，桌面应用 592 项通过，18 项默认跳过。
- `python -B tools/test_release_boundary.py` 9 项通过；`cargo build --release --offline` 无警告；Releases 构建与安装程序由 `tools/package.py` 从干净检出重新构建，安装器内嵌载荷与发布文件逐字节一致。
- `python -B tools/notices.py checks/third-party.txt` 生成的许可文本与 `dist/THIRD_PARTY_NOTICES.txt` 哈希一致（361 crates，254 段文本）。

## 实机复测

| 项目 | 结果 |
| --- | --- |
| 封面点击进入沉浸（240 Hz 显示器） | 播放中点击 hero 封面：进入 81 帧（0.338 秒）无超过 5 ms 的帧；退出 0.26 秒内无慢帧（此前退出首帧 6.6 ms 的单帧开销来自 dock 玻璃同步重渲与退出后精修，已通过后台精修、hold 冻结与桌面首帧跳过消除）；改缓动前入场 dt 峰值 9.5/6.3/8.9 ms |
| dock 玻璃 | 内容变化帧以运动密度逐帧重渲（实测约 1.7–2.2 ms），静止后后台精修（捕获约 2.0–2.6 ms，模糊/折射在 worker 线程）；空闲 CPU 约 0.4 核 |
| QQ 音乐页 | 推荐流、搜索、排行榜、本机歌单与逻辑 911×512 紧凑窗口实测：头部、分段标签、模块标题与歌曲行无重叠或截断（截图 `checks/qq-new-feed2.png`、`qq-new-results.png`、`qq-new-compact.png`） |
| 安装程序 | `luma-setup.exe --version` 输出 `Luma Music 安装程序 0.9.0`；静默安装与迁移、快捷方式、注册表项、原地升级、占用文件回滚、卸载保留数据、`--remove-data` 卸载、重装均通过 |

## 未验证

- 未逐一验证全部音质档位与 DTS:X 多声道播放；DTS、AC-4、E-AC-3 播放依赖外置解码组件。
- 桌面歌词与安装程序只在本机 Windows x64、240 Hz 显示器上复测，未在其他分辨率、多显示器与不同 DPI 组合下逐一验证。
- 安装程序与卸载程序未签名，Windows SmartScreen 会提示；首次运行需用户确认。
- 未运行 Clippy（当前工具链未安装 `cargo-clippy`）。
