# Luma Music 0.11.1 Windows 桌面版构建与验证

使用播放器可从[发布页](https://github.com/L1angYun/LumaMusic/releases)下载 `LumaMusic-0.11.1-windows-x64-setup.exe` 按向导安装，或者下载 `LumaMusic-0.11.1-windows-x64.zip`，解压到本机可写目录后启动 `LumaMusic.exe`。QQ 音乐的登录、曲目选择和播放控制都在桌面应用内完成。首次使用可参阅[QQ 音乐使用说明](qqmusic.md)。

本文在 Windows x64 上使用 PowerShell。构建桌面应用和仅编译 [`luma-core` 共享库](platforms.md)需要的依赖不同。

## 准备源码

**从发布页下载。** 将 `LumaMusic-0.11.1-source.zip` 和同一版本的 `SHA256SUMS.txt` 放在同一目录。在该目录打开 PowerShell，先核对下载内容。若要校验 Windows 便携包，只需将第一行的文件名换成便携包文件名。

```powershell
$zip = 'LumaMusic-0.11.1-source.zip'
$sums = Get-Content -LiteralPath .\SHA256SUMS.txt -ErrorAction Stop
$hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256 -ErrorAction Stop).Hash
if ($sums -contains "$hash  $zip") {
    Write-Output "$zip 校验通过"
} else {
    throw '压缩包与校验清单不一致'
}
```

校验通过后，将源码包解压到新的目录。项目提供的源码包已包含固定版本的 `vendor/miuix`。GitHub 自动生成的 Source code 压缩包缺少子模块内容。

```powershell
Expand-Archive -LiteralPath .\LumaMusic-0.11.1-source.zip -DestinationPath .\luma-source -ErrorAction Stop
Set-Location .\luma-source\LumaMusic-0.11.1
```

**从 Git 检出。** 如果需要修改代码或重新打包，使用 Git 克隆仓库。以下命令获取默认分支。要复现某次发布，请在进入项目目录后、更新子模块前，切换到对应的发布标签。

```powershell
git clone https://github.com/L1angYun/LumaMusic.git
Set-Location LumaMusic
git submodule update --init --recursive
git submodule status -- vendor/miuix
```

两种方式都应能在项目根目录找到 `Cargo.lock`、`crates/luma-core/Cargo.toml`、`crates/luma-codec/Cargo.toml` 和 `vendor/miuix/Cargo.toml`。0.11.1 固定使用 [miuix-rs 的 `2fee7ce` 提交](https://github.com/L1angYun/miuix-rs/tree/2fee7ce0b9ca8f0dbf605754ac9cd523d12eea10)。用 Git 检出时，`git submodule status` 应显示 `2fee7ce0b9ca8f0dbf605754ac9cd523d12eea10`，行首为空格。

## 预取依赖并编译桌面应用

安装支持 Rust 2024 的稳定版工具链，使用 `x86_64-pc-windows-msvc`。在 Visual Studio 生成工具中选择「使用 C++ 的桌面开发」，安装 x64 MSVC 和 Windows SDK。播放 AC-3 或 E-AC-3 时，另需在 `PATH` 中提供 FFmpeg 和 FFprobe。

桌面应用通过 [`Cargo.toml`](../Cargo.toml) 引入 `qqmusic-api`，来源为 [YAQMC/qm-api-rs](https://github.com/YAQMC/qm-api-rs/tree/0245f09606b559005835724e3af0a83b0afe5cb1)，Git 提交固定为 `0245f09606b559005835724e3af0a83b0afe5cb1`。`Cargo.lock` 记录了同一提交。发布源码包包含 miuix-rs，首次构建仍需联网预取这个 Git 依赖和 Cargo 软件包仓库中的其他依赖。

在项目根目录运行下列命令。示例把 Cargo 缓存、构建产物和临时文件放在项目所在盘。已有 Cargo 缓存或自定义配置时，可跳过设置 `CARGO_HOME` 的一行。预取、构建和打包应使用同一份缓存。

```powershell
$env:CARGO_HOME = "$PWD\checks\cargo"
$env:CARGO_TARGET_DIR = "$PWD\target"
$env:TEMP = "$PWD\checks\tmp"
$env:TMP = $env:TEMP
New-Item -ItemType Directory -Path $env:TEMP -Force | Out-Null
cargo fetch --locked --target x86_64-pc-windows-msvc
if ($LASTEXITCODE -ne 0) { throw '依赖预取失败' }
cargo build --release --locked --offline --package luma-music --bin luma-music
```

默认生成 `target/release/luma-music.exe`。如果显式设置了目标平台，程序在 `target/x86_64-pc-windows-msvc/release/` 下。若离线构建提示缺少 Git 提交或 crate，检查 `CARGO_HOME` 与目标平台，再联网重试预取。切换锁文件版本后也需要补齐相应依赖。

桌面应用负责窗口、音频设备、系统媒体控制、原生 QQ 音乐请求和 Windows 授权存储。`cargo build --release --locked --offline --package luma-core` 可单独编译歌单、匹配、队列和时间轴等共享逻辑。其他目标见[平台与共享核心](platforms.md)。

## 测试与诊断

默认测试使用合成数据和本机模拟服务。Windows 授权存储用例只使用测试数据，无需登录或提供密钥。格式与静态检查需要安装 rustfmt 和 Clippy。

```powershell
cargo test --workspace --release --locked --offline
cargo fmt --package luma-core --package luma-music -- --check
cargo clippy --workspace --release --locked --offline --all-targets --no-deps -- -D warnings
python -B tools/test_release_boundary.py
```

下面的专项测试默认跳过。请逐条执行，每次核对测试名和通过数量。若结果为 `0 tests`，请检查过滤词与当前源码是否一致。`--offline` 只限制 Cargo 获取依赖，测试本身的网络访问取决于所选用例。

### QQ 音乐公开目录

下列三组测试需要联网，使用公开数据，无需登录。`native_public_catalog` 从推荐歌单读取歌曲列表，核对曲目 MID、详情和音质档位信息。它不请求音频，返回的档位也无法证明某个账号有播放权限。同组还覆盖歌曲检索翻页、歌手作品、专辑和公开榜单。另两组分别检查搜索建议和推荐内容。

```powershell
cargo test --release --locked --offline -p luma-music native_public -- --ignored --nocapture --test-threads=1
cargo test --release --locked --offline -p luma-music public_search -- --ignored
cargo test --release --locked --offline -p luma-music public_discovery -- --ignored
```

可选的[只读曲库协议](catalog.md)使用进程管道。默认测试中的 `qq_catalog_port` 用例模拟乱序返回、超时、逐条失败、非法响应及断开。编译、运行和发布独立版无需提供外部程序。

### 静音播放与切换音质

这些测试需要可用的音频输出设备，播放器以零音量运行。第一项通过合成 PCM 验证暂停时切换音质后仍停在原位置，恢复播放后还能向前和向后定位。它在本机模拟不同音质的输入，不请求腾讯曲目。

```powershell
cargo test --release --locked --offline -p luma-music native_transport_muted_changes_quality_while_paused_and_seeks_in_both_directions -- --ignored --nocapture
cargo test --release --locked --offline -p luma-music muted_output_device_round_trip -- --ignored
cargo test --release --locked --offline -p luma-music muted_daily_playback -- --ignored
cargo test --release --locked --offline -p luma-music muted_continuous_album -- --ignored
cargo test --release --locked --offline -p luma-music muted_server_playback -- --ignored
cargo test --release --locked --offline -p luma-music muted_progressive_server_playback -- --ignored
cargo test --release --locked --offline -p luma-music muted_queue_to_player -- --ignored
```

安装 FFmpeg 后，还可运行下列测试。用例以合成信号生成两种 FLAC 输入并检查播放进度、解码采样率及切换行为。

```powershell
$env:LUMA_TEST_FFMPEG = (Get-Command ffmpeg -CommandType Application | Select-Object -First 1).Source
cargo test --release --locked --offline -p luma-music native_transport_muted_switches_pcm_to_flac -- --ignored --nocapture
```

服务器用例仅连接本机回环地址。连续播放测试可用环境变量 `LUMA_TEST_SOAK_SECONDS` 指定时长，单位为秒。设备用例检查解码引擎的状态与进度，无法据此判断硬件出声时刻或实际听感。

如需验证本地文件，请将有权使用的测试音频放入 `checks/sample`，再运行下列命令。

```powershell
$env:LUMA_TEST_DIR = "$PWD\checks\sample"
cargo test --release --locked --offline -p luma-music muted_library_playback -- --ignored --nocapture
```

### 由账号本人验证扫码与授权播放

请由账号本人在自己的设备上完成这一步。将刚编译的程序放入单独的可写空目录，或在空目录解压便携包。正常启动，不带 `--snapshot`。扫码前关闭录屏和屏幕共享。

1. 打开「QQ 音乐」，选择「登录 QQ 音乐」中的「QQ 音乐 App 扫码」「QQ 扫码登录」或「微信扫码登录」。用自己的手机扫码，核对手机显示的授权内容，确认后再继续。
2. 登录后，自行确认「我的歌单」或「每日推荐」能加载。选择自己有权播放的歌曲，点「播放」，核对曲名、进度、暂停、恢复与定位。打开「音质」选择其他可用档位，核对切换结果。实际可播范围由腾讯返回的账号权益和曲目授权决定。
3. 默认登录仅在本次应用运行期间有效。Windows 上可主动选择「在此电脑保持登录」，应用使用当前 Windows 用户的 DPAPI 保护登录信息。测试结束后可点「退出登录」。如界面提示仍有已保存登录，选择「移除已保存登录」。

记录结果时只需注明应用版本、验证步骤和是否通过。请勿分享二维码、账号、私人歌单、播放地址、授权凭据或 `LumaData` 目录。更多说明见 [QQ 音乐授权说明](qq-access.md)。

### 复测窗口闪动

把一段足够覆盖整轮测试的音频放在 `checks/sample.wav`。以下示例直接运行默认路径下新编译的程序，逐条执行并等窗口自动关闭。诊断模式静音且不保存曲库状态。使用 `--local` 或前台滚动诊断时会读取程序旁的 `LumaData`，分享截图前请检查曲目信息。

```powershell
$exe = '.\target\release\luma-music.exe'
& $exe --snapshot "$PWD\checks\idle.png" --observe 3 --frames 160
& $exe --snapshot "$PWD\checks\play.png" --audio "$PWD\checks\sample.wav" --playing --observe 3 --frames 180
& $exe --snapshot "$PWD\checks\gl.png" --audio "$PWD\checks\sample.wav" --playing --gl --observe 3 --frames 120
```

以上示例检查后台渲染。要复测前台闪动，请按[前台闪烁复测说明](display-check.md)加上 `--sample-window`，并核对 `valid=true`。自然刷新和连续截图是两个不同的阶段，应分别查看刷新间隔。

## 按需更新 miuix-rs

只在准备升级界面库时执行。先检查子模块内的本地修改，再查看上游改动。

```powershell
git -C vendor/miuix status --short
git -C vendor/miuix fetch --no-tags origin main
git -C vendor/miuix log --oneline HEAD..FETCH_HEAD
```

确认子模块工作区干净且决定升级后，运行 `git -C vendor/miuix switch --detach FETCH_HEAD`。如果依赖发生变化，在根目录用 `cargo build --release` 更新锁文件，检查差异，再按上文重新构建和测试。验证后将子模块指针与锁文件的改动一同记录到主仓库。

## 生成和核对发布包

需要 Python 3.11 或更新版本，以及干净的 Git 检出。源码 ZIP 可以直接编译，重新打包还需要主仓库和 miuix-rs 的 Git 历史。先按上文预取 Windows x64 依赖。确认主仓库和子模块没有待处理的更改，输出目录尚不存在，再执行打包命令。

```powershell
git status --short --ignore-submodules=none
git submodule status -- vendor/miuix
python -B tools/package.py checks/release-0.11.1
```

[打包脚本](../tools/package.py)先核对源码中的 `Cargo.toml` 与 `Cargo.lock`，再由[许可清单脚本](../tools/notices.py)离线读取 Windows x64 的实际依赖树。许可文本确定后，脚本用同一组发布文件与卸载程序离线编译 `luma-setup.exe`，并核对安装器内嵌载荷与发布文件逐字节一致、版本号与 `Cargo.toml` 相同。三处都必须指向上文的 `qm-api-rs` 提交。脚本还会核对上游 `LICENSE` 和 `THIRD_PARTY_NOTICES.md` 的内容。只检查第三方声明时，可以单独执行 `python -B tools/notices.py checks/third-party.txt`。

依赖检查通过后，脚本离线构建桌面应用，使用 Cargo 本次报告的程序路径。构建前后都要核对两个仓库的版本和工作区状态。默认将 Rust 编译目录映射为相对路径。项目路径不含空格时，脚本也会设置 MSVC 路径映射。自定义编译选项时请自行设置相应的映射。

| 输出文件 | 可核对的内容 |
| --- | --- |
| `LumaMusic-0.11.1-windows-x64-setup.exe` | 安装程序（未签名），内嵌便携包中同一组文件、版本清单 `install-manifest.json` 与卸载程序 `Uninstall.exe`。默认安装到当前用户的 `%LOCALAPPDATA%\Programs\LumaMusic`，写入 `HKCU` 卸载项与开始菜单快捷方式；升级保留已安装的 `LumaData`，卸载默认也保留。支持 `/S` 静默安装与 `--dir` 指定目录。 |
| `LumaMusic-0.11.1-windows-x64.zip` | 仅包含 `LumaMusic.exe`、`README.md`、`LICENSE` 和 `THIRD_PARTY_NOTICES.txt`。第三方声明收录依赖许可、固定版本的上游源码链接、上游附带的第三方声明和[项目内改编说明](qm-api-notices.md)。 |
| `LumaMusic-0.11.1-source.zip` | 包含主仓库及其固定的 miuix-rs 源码。脚本按两个 Git 提交逐项核对路径和内容，包括共享库、原生 QQ 音乐模块、界面模块、安装程序 `crates/luma-installer`、应用图标、GLSL 与 WGSL 着色器、文档和许可证。Cargo 依赖缓存需另行预取。 |
| `SHA256SUMS.txt` | 安装程序与两个 ZIP 的 SHA-256 校验值。用本文开头的命令分别核对，每次替换 `$zip` 的文件名。 |

源码检查会拒绝 `checks`、`dist`、`target` 和 `LumaData` 等目录，以及常见私人媒体、登录凭据、密钥文件和带私钥标记的文本。它保留 miuix-rs 的文档截图、图标和示例纹理。文件名与标记检查无法识别所有敏感内容，发布前仍需查看提交清单。脚本写完压缩包后会逐项读回校验，再生成校验清单。
