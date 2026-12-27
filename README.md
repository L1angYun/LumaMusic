# Luma Music

Windows 原生音乐播放器，使用 Rust、[miuix-rs](https://github.com/L1angYun/miuix-rs) 和 egui 构建。默认进入曲库。点底栏封面进入沉浸播放，右上角切换流光、弦潮、星环和远山。

[下载 Windows x64 便携版](https://github.com/L1angYun/LumaMusic/releases/latest) · [问题反馈](https://github.com/L1angYun/LumaMusic/issues)

## 第一次使用

将压缩包解压到有写入权限的目录，运行 `LumaMusic.exe`。建议安装 MiSans。没有 MiSans 时使用 Windows 自带的微软雅黑。图形特效需要支持 OpenGL 的驱动。

- 点「添加音乐」或右侧文件夹图标，也可拖入音频、目录、M3U 和 M3U8 本地播放列表。
- 在左侧选择「QQ 音乐」，可按歌曲、歌手和专辑查看搜索结果。若已在本地找到对应版本，可以在应用内播放。也可以打开 QQ 音乐官方详情页。
- 在播放队列中设置定时停止，可选播完本首、15、30 或 60 分钟。下次启动会还原本地队列和播放进度，按播放键继续。
- 「导入歌单文件」支持 JSON、CSV、TSV、TXT。表格至少要有歌名和歌手两列，文本每行写一条 `歌名 - 歌手`。导入保留匹配顺序，跳过重复、缺失及有歧义的录音。
- 播放器读取本地专辑封面、同名图片、同名 LRC、TTML、UTF-8 明文 QRC 和内嵌歌词。可从歌曲行的更多菜单手动关联歌词文件。点同步歌词可跳转，滚动后会自动回到当前行。
- 「个人服务器」支持自己的 OpenSubsonic 曲库，服务端须支持 [API Key](https://opensubsonic.github.io/docs/extensions/apikeyauth/) 和 [表单 POST](https://opensubsonic.github.io/docs/extensions/formpost/)。远程连接要求 HTTPS。密钥只保存在本次会话，选中歌曲后先将音频临时保存到程序数据目录，单首上限 512 MiB。
- 支持常用 FLAC、MP3、WAV、Ogg Vorbis 和兼容的 AAC/M4A。普通 AC-3 或 E-AC-3 音轨另需在 PATH 中安装 FFmpeg 和 FFprobe，临时转换为 48 kHz 双声道 WAV，上限 256 MiB。

## QQ 音乐支持范围

这是独立的第三方项目。使用 QQ 音乐公开的搜索建议服务，结果数量和可用性取决于该服务。当前未接入 QQ 账号登录、会员音源、云端歌单同步、受保护的下载文件或二进制 QRC 缓存。可参考 [QQ 音乐合作接入说明](https://y.qq.com/music_developer/#/docs/openapi#/overview)。

本机年报只根据本地文件播放时实际推进的音频帧估算，拖动快进不会增加收听时长。可在「本机年报」选定年份，导出包含月度统计和曲目排行的 JSON。导出文件不包含路径和逐次收听时间。应用没有向 QQ 音乐上报播放，没有与官方好友排行和年终总结联动。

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
$env:LUMA_TEST_DIR = "E:\Music"
cargo test --release muted_library_playback -- --ignored --nocapture
```

图形渲染、逐字歌词及桌面交互为本项目的 Rust 和 GLSL 实现。界面设计参考 VoxelightLauncher 和 iPad 横屏音乐播放体验。未打包字体、专辑图或音乐。

## 许可

[GNU GPL v3.0 only](LICENSE)。miuix-rs 的来源及第三方许可见 [NOTICE](vendor/miuix/NOTICE) 和 [Apache License 2.0](vendor/miuix/licenses/Apache-2.0.txt)。
