# Luma Music 多端计划

**0.4.0 提供 Windows x64 客户端。** 这次更新了 Windows 界面，沿用 0.3.0 的共享核心。同一份 [luma-core](../crates/luma-core/src/lib.rs) 已在 Windows 上运行测试，并交叉编译到下表中的其他目标。其余平台完成的是 Rust 库编译，尚无可安装客户端。没有在手机或 Mac 上验证出声、界面、功耗或系统媒体控制。

| 目标 | 已核对的 Rust 目标 | 客户端交付前还要做什么 |
| --- | --- | --- |
| Windows | `x86_64-pc-windows-msvc` | 持续验证显示器、音频输出、曲库和 QQ 音乐目录功能 |
| macOS | `aarch64-apple-darwin` | 在 Mac 上构建应用包，适配系统目录、中文字体、媒体键、音频输出与签名 |
| Linux | `x86_64-unknown-linux-gnu` | 验证 Wayland / X11、桌面文件选择器、音频输出、MPRIS 与发行包 |
| Android | `aarch64-linux-android` | 接入文件选择器、音频焦点、媒体会话、前台播放服务与触屏布局 |
| iPhone、iPad | `aarch64-apple-ios`、`aarch64-apple-ios-sim` | 在 macOS 上用 Xcode 接入音频会话、锁屏控制、文件访问和应用签名，在真机验证 |

## 共享的部分

Windows 版直接依赖核心库。核心可单独构建，不引入 miuix、egui、窗口、系统密钥存储、音频输出驱动或网络客户端。音频设备的实际输出与解码线程仍由桌面播放器负责。

- **QQ 音乐**用同一套目录字段、分享链接解析、版本匹配、单行更正和新旧歌单对比。由平台层在获得用户允许后读取歌单字节，使用 `qq::parse_export_bytes`。没有真实文件路径的媒体库可通过 `QqList::binding_statuses_with` 提供可用性判断。
- **歌词**使用 `lyrics::parse_bytes` 统一读取 LRC、TTML 和明文 QRC。时间轴、逐字结束时间、翻译、音译和伴唱信息共用。当前客户端已支持按曲目校时，输出设备补偿需要另行适配。
- **播放**共用重复行队列、随机顺序、续播、进度核算、定时停止和渐进式缓冲。移动端应按可用内存指定 `progressive::channel_with_limit` 的上限。

## 今天可以在设备间带走什么

打开「QQ 音乐 → 我的歌单」，选择歌单，点击「导出歌单」。在另一份 Luma Music 里通过「导入歌单」选择导出的 JSON。使用自行选择的传输方式，应用不会上传文件。文件名、歌单名和歌曲信息可能透露收听偏好，请按需分享。

- 文件包含版本号、歌单名、是否只载入部分歌曲、歌曲顺序、重复行、歌名、艺人、专辑、时长和曲目标识。
- 文件不包含音频、歌词、账号授权、来源歌单 ID、收听历史和本机文件绑定。部分歌单导出后仍标记为部分，不能直接覆盖完整版本。
- 原先手动绑定或停用的行在新设备上暂停自动匹配。点击「已停用」为本机选择录音，或恢复自动匹配。更新同名歌单时，本机已有且仍兼容的明确选择优先。
- 仅支持手动导出与导入。没有后台账号同步。不同设备的文件路径、访问许可和服务端登录信息各自管理。

## 建议的交付顺序

1. **桌面适配。** 让 macOS、Linux 复用桌面界面与播放器。先在真实系统上验收本地曲库、歌单往返、播放、暂停、定位和休眠恢复，再验证个人服务器及沉浸播放。Windows 版继续优先解决 QQ 音乐接入和播放稳定性。
2. **Android。** 先打通选歌、播放、切歌、同步歌词和锁屏操作。竖屏分开设计封面和歌词页面，横屏和平板保留左右双栏。文件权限按 [Android 文档选择器](https://developer.android.com/training/data-storage/shared/documents-files) 处理，后台播放参考 [MediaSessionService](https://developer.android.com/media/media3/session/background-playback)。将业务队列作为唯一的播放顺序来源。
3. **iPhone 和 iPad。** 核心逻辑共用，外层处理[音频会话与后台播放](https://developer.apple.com/documentation/avfaudio/avaudiosession/category-swift.struct/playback)、[远程控制](https://developer.apple.com/documentation/mediaplayer/mpremotecommandcenter) 和沙盒文件访问。iPad 优先验收横屏双栏和分屏缩放。
4. **播放接续。** 待两端可稳定使用后再做可选同步。只在录音版本可确认时续播，保存重复歌曲所在的行和位置。找不到音源、存在多个版本或发生离线冲突时，由用户决定。新设备先独立取得音乐服务的授权。

QQ 音乐的个人查询、独立账号登录、完整音源、好友排行和年度回顾必须分别实测。客户端移植不会改变服务授权或统计口径。详见[授权与统计说明](qq-access.md)。

## 复测共享库

先准备对应的 [Rust 目标标准库](https://doc.rust-lang.org/rustc/platform-support.html) 和依赖缓存，随后在项目根目录执行。交叉编译只产生 Rust 库，不执行目标平台代码，也不要求连接手机。

```powershell
cargo test --release --locked -p luma-core
$targets = @(
    "aarch64-linux-android", "x86_64-unknown-linux-gnu",
    "aarch64-apple-darwin", "aarch64-apple-ios", "aarch64-apple-ios-sim"
)
foreach ($target in $targets) {
    cargo build --release --locked -p luma-core --target $target
    if ($LASTEXITCODE -ne 0) { throw "编译失败 $target" }
}
```

完整 Windows 版本的打包、离线测试和前台诊断见[构建说明](build.md)。
