# Luma Music 0.11.1 平台支持与共享核心

**0.11.1 提供 Windows x64 桌面客户端。** macOS、Linux、Android、iPhone 和 iPad 暂无可安装版本。下表列出各平台的 Rust 构建目标和还需要在设备上验证的工作。非 Windows 目标的复测范围限于 `luma-core` 共享库。

| 平台 | Rust 构建目标 | 客户端适配与验收 |
| --- | --- | --- |
| Windows | `x86_64-pc-windows-msvc` | 验证窗口缩放、音频输出、系统媒体控制、本地曲库、个人服务器和原生 QQ 音乐播放 |
| macOS | `aarch64-apple-darwin` | 在 Mac 上构建应用包，适配系统目录、中文字体、媒体键、音频输出与签名 |
| Linux | `x86_64-unknown-linux-gnu` | 验证 Wayland / X11、桌面文件选择器、音频输出、MPRIS 与发行包 |
| Android | `aarch64-linux-android` | 接入文件选择器、音频焦点、媒体会话、前台播放服务与触屏布局 |
| iPhone 和 iPad | `aarch64-apple-ios`、`aarch64-apple-ios-sim` | 在 macOS 上用 Xcode 接入音频会话、锁屏控制、文件访问和应用签名，并在真机验证 |

## 桌面应用与共享库的分工

[`luma-music` 桌面应用](../Cargo.toml)用 egui 和 miuix-rs 绘制窗口与控件，负责文件选择、封面、音频解码与输出、系统媒体控制和网络请求。QQ 音乐的扫码登录、个人歌单、音质选择和播放也在桌面端实现。Windows 上可选择由当前用户的 DPAPI 保护已保存登录。

桌面应用直接依赖 [`luma-core`](../crates/luma-core/src/lib.rs)。共享库的[依赖清单](../crates/luma-core/Cargo.toml)不包含桌面界面库、音频驱动、网络客户端或账号存储。其他平台可以复用下面的逻辑。

| 共享功能 | 平台接入方式 |
| --- | --- |
| 歌单与曲目匹配 | 平台读取用户选择的文件，用 `qq::parse_export_bytes` 解析字节、显示名和文件类型。核心处理目录字段、分享链接、版本匹配、单行更正和歌单更新。只提供媒体标识的设备可通过 `QqList::binding_statuses_with` 判断录音是否可用。 |
| 歌词与校时 | `lyrics::parse_bytes` 读取 LRC、TTML 和明文 QRC。核心处理逐字时间、翻译、音译和伴唱信息。平台负责显示、提供播放时钟和适配输出延迟。 |
| 队列与缓冲 | 核心处理重复行、循环、随机、续播、进度核算和定时停止。平台为 `progressive::channel_with_limit` 指定缓冲上限，负责获取音频、解码和实际输出。 |

## 在设备之间转移歌单

在「QQ 音乐 → 本机歌单」选择歌单，点击「导出歌单」。窄窗口中按钮显示为「导出」。自行传输 JSON 文件，再在另一份 Luma Music 中选择「导入歌单」。文件名、歌单名称和歌曲信息可能透露收听偏好，请按需分享。

- 文件包含版本号、歌单名、部分载入标记、歌曲顺序、重复行、歌名、艺人、专辑、时长和曲目标识。部分歌单只导出已载入的歌曲，导入后仍保留部分标记。
- 文件不携带音频、歌词、账号授权、来源歌单 ID、收听历史或本机文件路径。请在新设备上独立授权，保留各自的 `LumaData` 目录。
- 原先手动绑定或停用的行在新设备上暂停自动匹配。点击「已停用」为本机选择录音，或恢复自动匹配。更新同名歌单时，本机已有且仍兼容的明确选择优先。
- 导入和导出由用户手动发起。登录后的「我的歌单」读取账号下的歌单，本机绑定和播放进度由各设备分别管理。

## 后续平台适配计划

1. **macOS 和 Linux** 优先复用桌面界面与播放器。在真实系统上验收本地曲库、歌单往返、播放、暂停、定位和休眠恢复，再验证个人服务器、原生 QQ 音乐和沉浸播放。
2. **Android** 优先打通选歌、播放、切歌、同步歌词和锁屏操作。竖屏分开展示封面和歌词，横屏与平板保留双栏。文件访问参考 [Android 文档选择器](https://developer.android.com/training/data-storage/shared/documents-files)，后台播放参考 [MediaSessionService](https://developer.android.com/media/media3/session/background-playback)。
3. **iPhone 和 iPad** 由平台层处理[音频会话与后台播放](https://developer.apple.com/documentation/avfaudio/avaudiosession/category-swift.struct/playback)、[远程控制](https://developer.apple.com/documentation/mediaplayer/mpremotecommandcenter) 和沙盒文件访问。iPad 优先验收横屏双栏和分屏缩放。
4. **跨设备续播** 留待两端都能稳定播放后评估。需要保留录音版本、重复歌曲所在的行和播放位置。找不到音源、存在多个版本或发生离线冲突时，由用户选择如何继续。

各平台都要单独验证真实音频输出、界面、功耗和系统媒体控制。QQ 音乐的扫码确认与授权曲目播放由账号本人在自己的设备上验证，可播放范围以腾讯返回的权益和曲目授权为准。详见 [QQ 音乐授权说明](qq-access.md)。

## 复测共享库

先准备对应的 [Rust 目标标准库](https://doc.rust-lang.org/rustc/platform-support.html)。在工作区根目录预取依赖时，Cargo 也会解析桌面应用固定的 [qm-api-rs 提交](https://github.com/YAQMC/qm-api-rs/tree/0245f09606b559005835724e3af0a83b0afe5cb1)。首次预取需要联网。使用与[桌面构建](build.md)相同的 `CARGO_HOME` 可复用缓存。

```powershell
$targets = @(
    "aarch64-linux-android", "x86_64-unknown-linux-gnu",
    "aarch64-apple-darwin", "aarch64-apple-ios", "aarch64-apple-ios-sim"
)
rustup target add @targets
if ($LASTEXITCODE -ne 0) { throw '目标标准库安装失败' }
cargo fetch --locked
if ($LASTEXITCODE -ne 0) { throw '依赖预取失败' }
cargo test --release --locked --offline -p luma-core
if ($LASTEXITCODE -ne 0) { throw '共享库测试失败' }
foreach ($target in $targets) {
    cargo build --release --locked --offline -p luma-core --target $target
    if ($LASTEXITCODE -ne 0) { throw "编译失败 $target" }
}
```

测试在当前主机上运行。循环中的交叉编译只生成对应目标的 Rust 库，不执行目标平台代码，也不生成可安装应用。Windows 桌面版的打包、公开目录检查、静音设备测试和前台诊断见[构建与验证说明](build.md)。
