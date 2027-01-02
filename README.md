# Luma Music

Luma Music 是一个面向 QQ 音乐听众的第三方 Windows 播放器。推荐、歌单、搜索、音质、队列和歌词都在同一个原生窗口里。也可以播放本地文件和自己的 OpenSubsonic 曲库。

界面用 Rust、[miuix-rs](https://github.com/L1angYun/miuix-rs) 和 egui 实现，默认进入曲库。播放后，点曲库唱片或底栏封面进入沉浸播放。在右上角打开[十种场景的实时预览](https://github.com/L1angYun/LumaMusic/blob/main/docs/visuals.md)，选「流光」看同步歌词，或选「琉璃」「涟漪」体验随音乐变化的光影。

[下载 Windows x64 安装程序或便携版](https://github.com/L1angYun/LumaMusic/releases/latest) · [多端计划](https://github.com/L1angYun/LumaMusic/blob/main/docs/platforms.md) · [问题反馈](https://github.com/L1angYun/LumaMusic/issues)

首发平台是 Windows。客户端直接使用独立 Rust 库 `luma-core` 处理 QQ 歌单、歌词时间轴、队列与渐进缓冲。共享库已交叉编译到 Android、iOS/iPadOS、macOS 和 Linux。其他平台仍在开发准备阶段，尚无安装包。

## 第一次使用

从发布页下载 `LumaMusic-0.11.6-windows-x64-setup.exe` 并运行，可按向导安装到当前用户目录（`%LOCALAPPDATA%\Programs\LumaMusic`），创建开始菜单快捷方式，并选择是否从旧便携版的 `LumaData` 迁移数据；卸载默认保留 `LumaData`。也可以继续使用便携包：解压到有写入权限的文件夹，启动 `LumaMusic.exe`，升级时退出旧版并保留原目录下的 `LumaData`。界面内置 MiSans 三档字体，不依赖系统安装；内置字体不可用时才回退到系统微软雅黑或 egui 默认字体。

安装版和便携版都会在设置页提供「软件更新」：检查 GitHub Releases 的最新稳定版，查看更新说明，显示下载进度并支持取消，下载完成后校验安装包的 SHA-256，再由静默安装程序替换程序文件并重启。启动时自动检查默认开启，可在设置中关闭；检查和下载不会在未点击安装时自行安装。更新保留 `LumaData`。

- 点击「添加音乐」或拖入音频、目录和本地 M3U / M3U8 播放列表。支持常见 FLAC、MP3、WAV、Ogg Vorbis 和兼容的 AAC/M4A。内置纯 Rust 解码器可直接播放 AC-4（立体声至 5.1，含 QQ 音乐杜比全景声档的 IMS 立体声）以及 DTS Core、DTS-HD MA 与 DTS-UHD Profile 2（含 QQ 音乐 DTS:X 档的 5.1 声道混音）：裸流 `.dts`、DTS-WAV 和 `dtsc` / `dtsh` / `dtsl` / `dtsx` MP4。普通 AC-3 和 E-AC-3 音轨仍需要在 PATH 中安装 FFmpeg 与 FFprobe，临时转换为 48 kHz 双声道 WAV，上限 256 MiB。
- 进入「QQ 音乐 → 推荐」，点歌单和歌曲。要用自己的账号，点「登录 QQ 音乐」，首选「QQ 音乐 App 扫码」，也可用手机 QQ 或微信扫码确认。点「音质」设定首选档位。登录与在线音源为实验功能，请先了解下方的验证范围。
- 「导入歌单」支持 JSON、CSV、TSV 和 TXT。曲目保留原顺序和重复行，点「播放匹配」连续播放能确定版本的歌曲。
- 在「本机歌单」点击匹配状态，手动选择本地版本、停用这一行的自动匹配或恢复原选择。重导同名歌单或再次保存同一来源的个人歌单时，可以先核对增删、调序及能保留的版本选择，再决定是否更新。尚未加载完整的个人歌单只能另存。
- 在「本机歌单」点「导出歌单」，将 JSON 带到另一台设备，再通过「导入歌单」读取。保留重复行和歌曲版本，不包含音频、账号授权或文件绑定。原来手动选择的行会先停用自动匹配，点击「已停用」可重新选择录音。
- 音乐移动后，打开「设置 → 找回文件」，选择新文件夹并检查候选。只更新勾选项目的库内路径，保留收藏、歌词校时、队列和记录。
- 点歌曲行的更多菜单，选择「在线查找歌词…」「编辑歌词与校时…」或「关联歌词文件…」。播放器也会读取内嵌歌词和同名 LRC、TTML、明文 QRC。可单独拖入一份歌词，或在设置中批量匹配。
- 点底栏封面进入沉浸页。支持逐字高亮、翻译、音译、点击跳转和手动滚动。在「设置 → 外观与动态」切换液态玻璃、选择自定义背景图片（可选本地 PNG/JPEG/WebP/BMP/GIF，铺满桌面界面，可随时清除）、选择沉浸帧率、调节音频响应强度（0%–150%），也可以开启「减少动态效果」，停下背景与唱片并简化歌词动画。
- 播放队列可以定时停止。退出后保留本地队列、当前行和播放位置，下次启动保持暂停。顺序播放保留重复歌曲，随机播放每轮按不同曲目抽取。

## QQ 音乐

Luma 采用 [YAQMC 的开源接口库](https://github.com/YAQMC/qm-api-rs/tree/0245f09606b559005835724e3af0a83b0afe5cb1)。播放器、界面、音频输出和逐字歌词渲染由 Luma 实现。无需手机常连、模拟器、网页播放器或官方桌面客户端。

| 想做什么 | 操作 |
| --- | --- |
| 找新歌 | 打开「推荐」看访客歌单、新歌首发，或从「排行榜」进入具体榜单 |
| 找录音 | 搜索歌曲、歌手、专辑，或粘贴 QQ 音乐详情链接。点歌名选择 QQ 版本，点「本地播放」选择自己的文件 |
| 听个人推荐 | 登录后在「推荐」或账号菜单打开「每日推荐」「我的歌单」 |
| 听手机端推荐 | 打开「QQ 音乐 → 推荐」，读取手机端的每日 30 首、我的歌单、专属入口、宝藏好歌、猜你喜欢、专属乐流、为你推荐、雷达推荐、相似歌曲、推荐歌单、新歌速递和热门节目。点「播放」或「播放全部」开始播放 |
| 调音质 | 点 QQ 音乐页、底栏或沉浸页的音质控件。面板按当前歌曲的上游可用列表显示：自动、标准品质、HQ高品质、NAC品质、SQ无损品质、Hi-Res无损品质、5.1声道、臻品音质2.0、臻品全景声、臻品母带、杜比全景声、黑胶音质、360 Reality Audio、DTS:X。播放时显示实际格式 |
| 排下一首 | 在推荐新歌、搜索或歌单里右键点击歌曲，或点行末「更多操作」。有 QQ 队列时，可选「下一首播放」或「加入播放队列」 |
| 保存歌单 | 点「保存到歌单」。点心形或用歌曲菜单的「收藏到本机喜欢」，仅更新本机的喜欢列表 |
| 下载歌曲 | 播放 QQ 音乐时，在音质面板点「下载当前歌曲」，按当前音质下载、解密并保存；下载中再次点击可取消 |

**[验证范围](https://github.com/L1angYun/LumaMusic/blob/main/docs/verification-19.md)**　0.5.0 的试用者已确认扫码登录成功，打开了 30 首每日推荐，播放了高品质片段，并确认一首歌的双语歌词正确。另一首歌未显示同步歌词。0.11.4 起已接入 QQ 音乐官方 Android 听歌流水上报，实际是否计入好友排行与年度总结仍由 QQ 音乐后台决定。0.6.0 已在本机验证手机推荐完整页、我的歌单，以及 SQ 无损、臻品母带和 5.1 声道的流式播放：音频在内存中边下载、边解密、边播放，单曲上限 512 MiB，不启动外部进程、Python 或本地转发服务。0.7.0 新增了「下载当前歌曲」并移除了个人助手。0.8.0 新增桌面歌词透明浮窗、全应用真实液态玻璃、自定义背景与 Windows 安装程序，修复了「播放全部」，并让默认沉浸帧率跟随屏幕刷新；0.9.0 重做封面进出沉浸的非线性缓动并消除切换掉帧（dock 玻璃精修改为后台线程渲染），并把 QQ 音乐页头部、分区标签与歌曲行统一为曲库排版。0.9.1 统一界面字号、字重、间距、圆角、控件高度与动效令牌，歌曲行改由共享的 `RowMetrics` 计算，QQ 搜索结果、排行榜、公开歌单与本机歌单页控件一并归一。0.9.2 修复滚动后 dock 玻璃折射丢失（miuix 生成纹理 CPU 副本被驱逐）、撤销逐字发光中残留的前词回退并让所有已计时音节按词发光、QQ 音乐歌曲行显示真实专辑封面。0.10.0 内置纯 Rust 解码器，可直接播放 AC-4（立体声至 5.1，含 QQ `4000` 杜比全景声的 IMS 立体声）与 DTS Core、DTS-HD MA、DTS-UHD Profile 2（含 QQ `3000` DTS:X 的 5.1 声道混音），并加入桌面歌词异步读回、歌词行跨帧复用与最小化跳过界面重建。0.11.0 修正 QQ 640 kbps OGG 被播放成纯人声的问题（四声道双立体声混音合并）、5.1 声道折叠为立体声、音质菜单 VIP/SVIP 标识与登录过期/会员权益提示，并重做 GPU 液态玻璃、消除空闲重绘与首帧阻塞、统一界面组件与 miuix-rs 规范。0.11.1 重做沉浸歌词的连续过渡：换曲与远距跳转使用残影离场和错峰渐入，近距跳转、滚动浏览与暂停恢复平滑过渡，歌词、队列与分栏交叉溶解，逐字焦点、译文与间奏等待点连续变化。0.11.2 取消播放期逐字与整行缩放，逐字扫光改为严格单调的柔边推进，已唱前缀以稳定柔光衔接，词交接与暂停恢复不再回退，进句不再闪暗。0.11.3 在 0.11.2 的严格单调进度上恢复克制的沉浸歌词动效：逐词峰值约 +3% 的慢速呼吸、整句 +0.8% 轻聚与不超过 0.62pt 的上浮，恢复宽柔边扫光、亮核与分层光晕，词交接与暂停恢复仍不回退，进句不再闪暗。0.11.4 接入 QQ 音乐听歌时长流水上报，并改用移动端扫码入口让设备管理按手机设备登记；放大 QQ 页在宽屏下居中限宽、推荐卡自动增列至最多 9 列；封面进出改为重叠交叉淡变与线性页面显现，封面节拍抽动改为缓慢呼吸，慢速逐字歌词增强亮核与光晕层次。0.11.5 去掉专辑封面呼吸，并让沉浸场景只在场景选择器或诊断捕获时预热，进入与退出动画期间不再后台编译全部场景着色器，修复封面飞行中段卡顿。0.11.6 内置 MiSans 三档字体（Regular / Medium / Bold），并在设置页加入在线更新：检查最新稳定版、查看发布说明与大小、显示下载进度并支持取消，SHA-256 校验通过后由静默安装程序替换并重启，保留 LumaData。DTS-UHD Profile 3（`dtsy`）、AC-4 的 A-JOC 对象与双耳渲染尚未实现；会员高阶音质未全部验证。

可选的[只读曲库接口](https://github.com/L1angYun/LumaMusic/blob/main/docs/catalog.md)支持由受信任的本机程序补充推荐、搜索首屏和音质信息。连接后，「推荐」会多出「随心听」。登录、音频和账号授权留在 Luma。直接启动便携版使用内置目录。

详细操作见[QQ 音乐使用说明](https://github.com/L1angYun/LumaMusic/blob/main/docs/qqmusic.md)和[账号与音质说明](https://github.com/L1angYun/LumaMusic/blob/main/docs/qq-access.md)。

## 在线曲库与歌词

「个人服务器」连接自己的 OpenSubsonic 曲库，需要服务端支持 [API Key](https://opensubsonic.github.io/docs/extensions/apikeyauth/) 和 [表单 POST](https://opensubsonic.github.io/docs/extensions/formpost/)。远程连接要求 HTTPS，只有回环地址允许 HTTP。可从 QQ 音乐结果转到个人服务器按歌名和歌手查找。点播或排到下一首，实际播放时才请求音频与同步歌词。

兼容的音频可边接收边播放。暂存在内存中的单曲音频上限为 512 MiB，跳到未到达的位置会等待缓冲。个别文件需要完整索引才能起播。断开后移除服务器队列，服务器地址和授权不写入曲库。

播放 QQ 曲目时先匹配本地歌词，若只有逐行或未匹配到本地歌词，再按同一首录音请求可读的同步歌词。点底栏音质或沉浸页「…」，可以查看逐字、逐行或纯文本状态。只有逐行或没有歌词时，可主动点「查找逐字 · AMLL」，只向 GitHub 上的 AMLL 歌词库查询当前歌曲标识。也可以直接拖入带逐字时间的歌词 JSON 或明文 `.qrc.txt`。在线队列和临时歌词留在内存中。详见[歌词来源与匹配规则](https://github.com/L1angYun/LumaMusic/blob/v0.11.6/docs/qqmusic.md#歌词)。

为本地录音查词时，[AMLL](https://github.com/amll-dev/amll-ttml-db/wiki/使用歌词) 使用歌曲标识，[LRCLIB](https://lrclib.net/docs) 使用曲名和歌手。预览、确认曲目后再关联。编辑和新关联的在线歌词另存到 `LumaData/lyrics`，保留原始文件。仅处理可读文本，跳过二进制 QRC 和受保护的歌曲文件。

## 显示与兼容性

Windows 默认使用 Direct3D 12 和垂直同步。0.3.0 起，前台桌面默认跟随屏幕刷新，失焦、最小化或启用减少动态效果时暂停稳定刷新。若想减少高刷屏幕的空闲功耗，可在「设置」关闭「稳定刷新」。若驱动不兼容，可尝试 `LumaMusic.exe --gl`。详见[前台闪烁复测](https://github.com/L1angYun/LumaMusic/blob/main/docs/display-check.md)。

在「设置 → 播放设备」选择 Luma 的音频输出。也可使用 Windows 系统媒体控件和键盘的媒体键控制播放。

## 数据和快捷键

曲库、歌词关联、收藏、歌单、设置和本机历史位于程序旁的 `LumaData/library.json`。升级前先退出播放器，备份整个 `LumaData`。旧版可以读取新版曲库的常用字段，但重新保存可能丢掉新版独有的信息。回退时请使用旧程序和升级前的备份。

扫码登录默认只在本次运行有效。登录后选择「在此电脑保持登录」，才会在 `LumaData/qq-login.v1.dpapi` 保存受当前 Windows 用户保护的登录信息。下次启动自动验证，退出账号会尝试移除保存的登录。使用「关闭保持登录」可保留本次会话。

如果本机已经使用 `qqmusic-core` 登录，首次启动时 Luma 会自动导入这份登录，并保存为当前 Windows 用户保护的 Luma 登录，无需重新扫码。

在线播放不会把歌曲写入磁盘。点「下载当前歌曲」后，Luma 按当前音质下载并解密，保存到系统音乐文件夹的 `LumaMusic` 子目录；如果系统拒绝创建该目录，则保存到 `LumaData\Downloads`。下载中再次点击可取消，完成前只保留 `.part` 临时文件，失败或取消时会删除。

| 操作 | 快捷键 |
| --- | --- |
| 播放或暂停 | 空格 |
| 前后跳转 5 秒 | 左右键 |
| 音量和静音 | 上下键、M |
| 添加音频或聚焦搜索 | Ctrl+O、Ctrl+K |
| 打开或收起队列 | Ctrl+J |
| 显示或收起桌面歌词 | Ctrl+L |
| 曲库列表翻页、到首尾、打开当前行菜单 | PageUp / PageDown、Home / End、Shift+F10 |
| 场景面板切换画面、切换到强度调节 | 1–9、0 或方向键加回车，Tab |
| 隐藏或恢复可视化场景的控件 | H，单击画面也可恢复 |
| 切换全屏或返回 | F11、Esc |
| 歌词标记当前行并前进、另存 | Ctrl+Enter、Ctrl+S |

## 从源码构建

使用支持 Rust 2024 的稳定工具链以及 Windows MSVC 构建工具。

```powershell
git clone --recurse-submodules https://github.com/L1angYun/LumaMusic.git
Set-Location LumaMusic
$env:CARGO_HOME = "$PWD\checks\cargo"
$env:TEMP = "$PWD\checks\tmp"
$env:TMP = $env:TEMP
New-Item -ItemType Directory -Force $env:TEMP | Out-Null
cargo build --release --locked
cargo test --release --locked
```

构建结果位于 `target/release/luma-music.exe`。默认测试使用合成数据和本机模拟服务。联网元数据与音频设备测试需要显式选择。

```powershell
cargo test --release native_public -- --ignored --test-threads=1
cargo test --release native_transport_muted -- --ignored
cargo test --release public_search -- --ignored
cargo test --release muted_server_playback -- --ignored
cargo test --release muted_progressive_server_playback -- --ignored
cargo test --release muted_queue_to_player -- --ignored
$env:LUMA_TEST_DIR = "E:\Music"
cargo test --release muted_library_playback -- --ignored --nocapture
```

图形渲染、逐字歌词及桌面交互为本项目的 Rust、WGSL 和 GLSL 实现。界面设计参考 VoxelightLauncher 和 iPad 横屏音乐播放体验。应用内嵌 MiSans 三档字体（原文件未修改，许可与署名见 `resources/fonts/MiSans-LICENSE.txt` 和安装包附带的 `THIRD_PARTY_NOTICES.txt`）；未打包专辑图或音乐。

源码包 `LumaMusic-0.11.6-source.zip` 包含固定版本的 miuix-rs。GitHub 自动生成的源码压缩包不含子模块。请参阅[验证记录](https://github.com/L1angYun/LumaMusic/blob/main/docs/verification-19.md)和[构建说明](https://github.com/L1angYun/LumaMusic/blob/main/docs/build.md)。

## 许可

[GNU GPL v3.0 only](LICENSE)。QQ 音乐目录解析改编自 [YAQMC/qm-api-rs](https://github.com/YAQMC/qm-api-rs)，见[修改与许可声明](https://github.com/L1angYun/LumaMusic/blob/main/docs/qm-api-notices.md)。miuix-rs 的来源及第三方许可见 [NOTICE](https://github.com/L1angYun/miuix-rs/blob/2fee7ce0b9ca8f0dbf605754ac9cd523d12eea10/NOTICE) 和 [Apache License 2.0](https://github.com/L1angYun/miuix-rs/blob/2fee7ce0b9ca8f0dbf605754ac9cd523d12eea10/licenses/Apache-2.0.txt)。内置的 MiSans 字体版权归北京小米移动软件有限公司所有，按 [MiSans 字体知识产权许可协议](https://hyperos.mi.com/font/download)随应用使用，字体文件未作修改，也不单独分发；应用在设置页注明使用 MiSans 并链接到字体主页。
