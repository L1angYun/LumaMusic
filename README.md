# Luma Music

Luma Music 是面向 QQ 音乐听众的第三方 Windows 播放器。可以从 QQ 音乐的曲目和歌单找到自己收藏的录音，单独校准歌词，并在同一队列里播放本地文件和个人服务器曲目。**当前支持 QQ 音乐目录与个人查询，尚未接入 QQ / 微信独立登录或 QQ 音乐整曲音源。**

界面用 Rust、[miuix-rs](https://github.com/L1angYun/miuix-rs) 和 egui 实现，默认进入曲库。播放后，点曲库唱片或底栏封面进入沉浸播放。在右上角打开[十种场景的实时预览](https://github.com/L1angYun/LumaMusic/blob/main/docs/visuals.md)，选「流光」看同步歌词，或选「琉璃」「涟漪」体验随音乐变化的光影。

[下载 Windows x64 便携版](https://github.com/L1angYun/LumaMusic/releases/latest) · [多端计划](https://github.com/L1angYun/LumaMusic/blob/main/docs/platforms.md) · [问题反馈](https://github.com/L1angYun/LumaMusic/issues)

首发平台是 Windows。客户端直接使用独立 Rust 库 `luma-core` 处理 QQ 歌单、歌词时间轴、队列与渐进缓冲。共享库已交叉编译到 Android、iOS/iPadOS、macOS 和 Linux。其他平台仍在开发准备阶段，尚无安装包。

## 第一次使用

将便携包解压到有写入权限的文件夹，启动 `LumaMusic.exe`。升级时退出旧版，保留原目录下的 `LumaData`。界面优先读取已安装的 MiSans，缺少时回退到微软雅黑。

- 点击「添加音乐」或拖入音频、目录和本地 M3U / M3U8 播放列表。支持常见 FLAC、MP3、WAV、Ogg Vorbis 和兼容的 AAC/M4A。普通 AC-3 和 E-AC-3 音轨需要在 PATH 中安装 FFmpeg 与 FFprobe，临时转换为 48 kHz 双声道 WAV，上限 256 MiB。
- 从侧栏进入「QQ 音乐」，搜歌或粘贴分享链接。「导入歌单」支持 JSON、CSV、TSV 和 TXT。曲目保留原顺序和重复行，点「播放匹配」连续播放能确定版本的歌曲。
- 在「我的歌单」点击匹配状态，手动选择本地版本、停用这一行的自动匹配或恢复原选择。重导同名歌单或再次保存同一来源的个人歌单时，可以先核对增删、调序及能保留的版本选择，再决定是否更新。尚未加载完整的个人歌单只能另存。
- 在「我的歌单」点「导出歌单」，将 JSON 带到另一台设备，再通过「导入歌单」读取。保留重复行和歌曲版本，不包含音频、账号授权或文件绑定。原来手动选择的行会先停用自动匹配，点击「已停用」可重新选择录音。
- 音乐移动后，打开「设置 → 找回文件」，选择新文件夹并检查候选。只更新勾选项目的库内路径，保留收藏、歌词校时、队列和记录。
- 点歌曲行的更多菜单，选择「在线查找歌词…」「编辑歌词与校时…」或「关联歌词文件…」。播放器也会读取内嵌歌词和同名 LRC、TTML、明文 QRC。可单独拖入一份歌词，或在设置中批量匹配。
- 点底栏封面进入沉浸页。支持逐字高亮、翻译、音译、点击跳转和手动滚动。在「设置 → 外观与动态」切换液态玻璃、选择沉浸帧率、调节音频响应强度（0%–150%），也可以开启「减少动态效果」，停下背景与唱片并简化歌词动画。
- 播放队列可以定时停止。退出后保留本地队列、当前行和播放位置，下次启动保持暂停。顺序播放保留重复歌曲，随机播放每轮按不同曲目抽取。

## QQ 音乐

这是独立第三方项目。无需手机常连、模拟器或官方桌面客户端。不同操作需要的授权和音源不同。

| 使用方式 | 可用范围 |
| --- | --- |
| 无账号 | QQ 音乐公开搜索建议、分享链接识别、导入歌单、与本地曲库匹配、按歌曲标识查找歌词 |
| [个人 Skills 授权](https://y.qq.com/n/ryqq_v2/qqmusic_skills) | 主动查询歌曲、专辑、歌单、个人推荐、音乐榜单和分设备报告。默认仅本次使用，在 Windows 上可选择记住输入且已验证的个人授权 |
| QQ 音乐官网 | 「打开官网」和歌曲详情使用系统浏览器，由官网处理登录、播放和版权状态。浏览器的登录状态不会导入本应用 |
| 独立 QQ / 微信登录与 QQ 会员音源 | 本版尚未接入。个人查询授权不提供整曲音频。参见[腾讯音乐 OpenID 接入示例](https://github.com/tencentmusic/QQMusic_Innovation_QPlay_OpenID_Demo_Golang) |

见[QQ 音乐使用说明](https://github.com/L1angYun/LumaMusic/blob/main/docs/qqmusic.md)。官方听歌报告可在「听歌报告」分别查询全部设备、PC/Mac、手机或手机和车载。日报将同一天手动查到的时长并排显示。好友排行和年度回顾是否计入 PC 仍未验证。应用不会将本地或个人服务器的播放记录上报给 QQ 音乐。

「本机年报」按实际播放进度统计本地文件和个人服务器的收听时间，区分来源，跨午夜分日。快进不会增加时长，暂停后继续不重复计次。导出的 JSON 只含年度汇总、月度统计和曲目排行，不包含路径或逐次收听时间。请选择新文件名以防覆盖。

## 在线曲库与歌词

「个人服务器」连接自己的 OpenSubsonic 曲库，需要服务端支持 [API Key](https://opensubsonic.github.io/docs/extensions/apikeyauth/) 和 [表单 POST](https://opensubsonic.github.io/docs/extensions/formpost/)。远程连接要求 HTTPS，只有回环地址允许 HTTP。可从 QQ 音乐结果转到个人服务器按歌名和歌手查找。点播或排到下一首，实际播放时才请求音频与同步歌词。

兼容的音频可边接收边播放。暂存在内存中的单曲音频上限为 512 MiB，跳到未到达的位置会等待缓冲。个别文件需要完整索引才能起播。断开后移除服务器队列，服务器地址和授权不写入曲库。

在线歌词由用户主动查询。[AMLL](https://github.com/amll-dev/amll-ttml-db/wiki/使用歌词) 使用歌曲标识，[LRCLIB](https://lrclib.net/docs) 使用曲名和歌手。预览、确认曲目后再关联。编辑和新关联的在线歌词另存到 `LumaData/lyrics`，保留原始文件。仅处理可读文本，跳过二进制 QRC 和受保护的歌曲文件。

## 显示与兼容性

Windows 默认使用 Direct3D 12 和垂直同步。0.3.0 起，前台桌面默认跟随屏幕刷新，失焦、最小化或启用减少动态效果时暂停稳定刷新。若想减少高刷屏幕的空闲功耗，可在「设置」关闭「稳定刷新」。若驱动不兼容，可尝试 `LumaMusic.exe --gl`。详见[前台闪烁复测](https://github.com/L1angYun/LumaMusic/blob/main/docs/display-check.md)。

## 数据和快捷键

曲库、歌词关联、收藏、歌单、设置和本机历史位于程序旁的 `LumaData/library.json`。升级前先退出播放器，备份整个 `LumaData`。旧版可以读取新版曲库的常用字段，但重新保存可能丢掉新版独有的信息。回退时请使用旧程序和升级前的备份。

只有在个人查询验证成功后主动点击「记住授权」，才会在 `LumaData/qq-skills.v1.dpapi` 写入由当前 Windows 用户保护的副本。下次需点击「使用已保存授权」。请勿分享数据目录。在已保存的连接中点击「断开连接」，或在连接前点击「忘记已保存授权」，可移除本机副本。撤销服务端授权需在服务商处进行。

| 操作 | 快捷键 |
| --- | --- |
| 播放或暂停 | 空格 |
| 前后跳转 5 秒 | 左右键 |
| 音量和静音 | 上下键、M |
| 添加音频或聚焦搜索 | Ctrl+O、Ctrl+K |
| 打开或收起队列 | Ctrl+J |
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
cargo test --release public_search -- --ignored
cargo test --release muted_server_playback -- --ignored
cargo test --release muted_progressive_server_playback -- --ignored
cargo test --release muted_queue_to_player -- --ignored
$env:LUMA_TEST_DIR = "E:\Music"
cargo test --release muted_library_playback -- --ignored --nocapture
```

图形渲染、逐字歌词及桌面交互为本项目的 Rust、WGSL 和 GLSL 实现。界面设计参考 VoxelightLauncher 和 iPad 横屏音乐播放体验。未打包字体、专辑图或音乐。

源码包 `LumaMusic-0.4.0-source.zip` 包含固定版本的 miuix-rs。GitHub 自动生成的源码压缩包不含子模块。请参阅[验证记录](https://github.com/L1angYun/LumaMusic/blob/main/docs/verification-04.md)和[构建说明](https://github.com/L1angYun/LumaMusic/blob/main/docs/build.md)。

## 许可

[GNU GPL v3.0 only](LICENSE)。QQ 音乐目录解析改编自 [YAQMC/qm-api-rs](https://github.com/YAQMC/qm-api-rs)，见[修改与许可声明](https://github.com/L1angYun/LumaMusic/blob/main/docs/qm-api-notices.md)。miuix-rs 的来源及第三方许可见 [NOTICE](https://github.com/L1angYun/miuix-rs/blob/112dc0baef0a27385c7c8a2fd3ae7ecdf67734ee/NOTICE) 和 [Apache License 2.0](https://github.com/L1angYun/miuix-rs/blob/112dc0baef0a27385c7c8a2fd3ae7ecdf67734ee/licenses/Apache-2.0.txt)。
