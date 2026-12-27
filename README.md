# Luma Music

Windows 原生音乐播放器，使用 Rust、[miuix-rs](https://github.com/L1angYun/miuix-rs) 和 egui 构建。默认进入曲库。点底栏封面进入沉浸播放，右上角切换流光、弦潮、星环和远山。

[下载 Windows x64 便携版](https://github.com/L1angYun/LumaMusic/releases/latest) · [问题反馈](https://github.com/L1angYun/LumaMusic/issues)

## 第一次使用

将便携包解压到有写入权限的文件夹，启动 `LumaMusic.exe`。升级时退出旧版，保留原目录下的 `LumaData`。界面优先读取已安装的 MiSans，缺少时回退到微软雅黑。

- 点击「添加音乐」或拖入音频、目录和本地 M3U / M3U8 播放列表。支持常见 FLAC、MP3、WAV、Ogg Vorbis 和兼容的 AAC/M4A。普通 AC-3 和 E-AC-3 音轨需要在 PATH 中安装 FFmpeg 与 FFprobe，临时转换为 48 kHz 双声道 WAV，上限 256 MiB。
- 侧栏选择「QQ 音乐」，搜歌名、歌手或粘贴支持的分享链接。点击「导入歌单」能读 JSON、CSV、TSV 和 TXT。暂未匹配的条目也会保留。点「播放匹配」按原顺序播放已找到的本地版本。
- 点歌曲行的更多菜单，选择「在线查找歌词…」「编辑歌词与校时…」或「关联歌词文件…」。播放器也会读取内嵌歌词和同名 LRC、TTML、明文 QRC。可单独拖入一份歌词，或在设置中批量匹配。
- 点底栏封面进入沉浸页。支持逐字高亮、翻译、音译、点击跳转和手动滚动。四种场景根据封面配色和播放音频变化。减少动态效果会停止背景流动并简化歌词动画。
- 播放队列可以定时停止。退出后保留本地队列、当前行和播放位置，下次启动保持暂停。顺序播放保留重复歌曲，随机播放每轮按不同曲目抽取。

## QQ 音乐

这是独立第三方项目。无需手机常连、模拟器或官方桌面客户端。不同操作需要的授权和音源不同。

| 使用方式 | 可用范围 |
| --- | --- |
| 无账号 | QQ 音乐公开搜索建议、分享链接识别、导入歌单、与本地曲库匹配、按歌曲标识查找歌词 |
| [个人 Skills 授权](https://y.qq.com/n/ryqq_v2/qqmusic_skills) | 搜歌曲和歌单、每日推荐、猜你喜欢、音乐榜单、歌单详情、按设备查日周月报告。用户主动查询，密钥只在本次会话使用 |
| QQ 音乐官网 | 「打开官网」和歌曲详情使用系统浏览器，由官网处理登录、播放和版权状态。浏览器的登录状态不会导入本应用 |
| 独立 QQ / 微信登录与 QQ 会员音源 | 本版尚未接入。个人查询授权不提供整曲音频。参见[腾讯音乐 OpenID 接入示例](https://github.com/tencentmusic/QQMusic_Innovation_QPlay_OpenID_Demo_Golang) |

见[QQ 音乐使用说明](https://github.com/L1angYun/LumaMusic/blob/main/docs/qqmusic.md)。官方听歌报告可在「听歌报告」分别查询全部设备、PC/Mac、手机或手机和车载。日报将同一天手动查到的时长并排显示。好友排行和年度回顾是否计入 PC 仍未验证。应用不会将本地或个人服务器的播放记录上报给 QQ 音乐。

「本机年报」根据本地文件实际推进的音频时钟估算收听时间，快进不会增加时长。导出的 JSON 只含年度汇总、月度统计和曲目排行，不包含文件路径或逐次收听时间。请选择新文件名以防覆盖。

## 在线曲库与歌词

「个人服务器」可以连接自己的 OpenSubsonic 曲库，需要服务端支持 [API Key](https://opensubsonic.github.io/docs/extensions/apikeyauth/) 和 [表单 POST](https://opensubsonic.github.io/docs/extensions/formpost/)。远程连接要求 HTTPS，只有回环地址允许 HTTP。可从 QQ 搜索结果转到个人曲库按歌曲名和歌手重新查找，选中服务器版本后才获取音频和可用的同步歌词。单曲完整下载到程序数据目录后播放，上限 512 MiB，Windows 在最后一个文件句柄关闭时清理。密钥不保存到配置文件。

在线歌词由用户主动查询。[AMLL](https://github.com/amll-dev/amll-ttml-db/wiki/使用歌词) 使用歌曲标识，[LRCLIB](https://lrclib.net/docs) 使用曲名和歌手。预览、确认曲目后再关联。编辑和新关联的在线歌词另存到 `LumaData/lyrics`，保留原始文件。仅处理可读文本，跳过二进制 QRC 和受保护的歌曲文件。

## 显示与兼容性

Windows 默认使用 Direct3D 12 和垂直同步。若曲库在自适应刷新率屏幕上有亮度波动，可试用「设置 → 稳定刷新」。它只对前台曲库、收藏、最近播放和本地歌单生效，最小化或减少动态效果时暂停。使用 `LumaMusic.exe --steady` 可只在本次启动试用。若显卡驱动不兼容，可运行 `LumaMusic.exe --gl` 尝试 OpenGL。

## 数据和快捷键

曲库、歌词关联、收藏、歌单、设置和本机历史位于程序旁的 `LumaData/library.json`。程序只索引用户选择的原文件。切换版本时保留 `LumaData` 目录。请勿公开个人数据目录。

| 操作 | 快捷键 |
| --- | --- |
| 播放或暂停 | 空格 |
| 前后跳转 5 秒 | 左右键 |
| 音量和静音 | 上下键、M |
| 添加音频或聚焦搜索 | Ctrl+O、Ctrl+K |
| 打开或收起队列 | Ctrl+J |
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
$env:LUMA_TEST_DIR = "E:\Music"
cargo test --release muted_library_playback -- --ignored --nocapture
```

图形渲染、逐字歌词及桌面交互为本项目的 Rust、WGSL 和 GLSL 实现。界面设计参考 VoxelightLauncher 和 iPad 横屏音乐播放体验。未打包字体、专辑图或音乐。

源码包 `LumaMusic-0.2.0-source.zip` 已包含项目固定版本的 miuix-rs。GitHub 自动生成的源码压缩包不含子模块。请参阅[验证记录](https://github.com/L1angYun/LumaMusic/blob/main/docs/verification.md)和[构建说明](https://github.com/L1angYun/LumaMusic/blob/main/docs/build.md)。

## 许可

[GNU GPL v3.0 only](LICENSE)。miuix-rs 的来源及第三方许可见 [NOTICE](vendor/miuix/NOTICE) 和 [Apache License 2.0](vendor/miuix/licenses/Apache-2.0.txt)。
