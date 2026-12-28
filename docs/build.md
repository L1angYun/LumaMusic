# Windows 构建与诊断

项目采用 Rust 2024，0.3.0 发布验证使用 x86_64-pc-windows-msvc、Rust 1.100.0、egui 0.32.3 和 miuix-rs [d140d51](https://github.com/L1angYun/miuix-rs/commit/d140d51b5e39a11ada41cbf6d1928c60d5aab65b)。源码包已包含对应子模块。Git 检出则先运行 `git submodule update --init --recursive`。

## 在工作目录构建

先进入项目根目录并准备 MSVC、Windows SDK 和 Rust。以下示例把依赖、编译产物和临时文件留在当前项目所在盘。

```powershell
$env:CARGO_HOME = "$PWD\checks\cargo"
$env:CARGO_TARGET_DIR = "$PWD\target"
$env:TEMP = "$PWD\checks\tmp"
$env:TMP = $env:TEMP
New-Item -ItemType Directory -Path $env:TEMP -Force | Out-Null
cargo build --release --locked
cargo test --release --locked
cargo fmt --package luma-core --package luma-music -- --check
cargo clippy --workspace --release --locked --all-targets --no-deps -- -D warnings
```

工作区默认包含桌面应用 `luma-music` 与共享库 `luma-core`。只构建或测试其中一个包可用 `-p` 指定。共享库的其他编译目标见[多端计划](platforms.md)。

普通测试使用合成数据或本机模拟服务，Windows 个人授权只验证测试数据的本机加密、恢复及删除。下列单独测试会访问公开搜索建议或静音使用真实音频设备。三个服务器相关测试都使用本机回环和合成信号。最后一个测试读取选定的音乐目录，只用于已获授权的文件。

```powershell
cargo test --release --locked public_search -- --ignored
cargo test --release --locked muted_server_playback -- --ignored
cargo test --release --locked muted_progressive_server_playback -- --ignored
cargo test --release --locked muted_queue_to_player -- --ignored
$env:LUMA_TEST_DIR = "E:\Music"
cargo test --release --locked muted_library_playback -- --ignored --nocapture
```

## 跟踪 miuix-rs 更新

```powershell
git -C vendor/miuix fetch --no-tags origin main
git -C vendor/miuix status --short
git -C vendor/miuix log --oneline HEAD..origin/main
```

先查看上游改动和子模块内是否有本地修改。决定更新后，在干净子模块运行 `git -C vendor/miuix switch --detach origin/main`。在根目录重新构建并检查 `Cargo.lock` 的差异，验证后一起记录子模块指针与锁文件。普通构建始终按仓库固定版本执行。

## 复测整窗闪动

使用测试目录中的程序副本。默认不读正式曲库。`--local` 与前台滚动诊断会从测试程序旁的 `LumaData` 读取。诊断模式静音且不保存曲库状态。图片会包含曲目信息，分享前注意隐私。

```powershell
$exe = ".\target\release\luma-music.exe"
& $exe --snapshot "$PWD\checks\idle.png" --observe 3 --frames 160
& $exe --snapshot "$PWD\checks\play.png" --audio "E:\Music\sample.wav" --playing --observe 3 --frames 180
& $exe --snapshot "$PWD\checks\gl.png" --audio "E:\Music\sample.wav" --playing --gl --observe 3 --frames 120
```

上述命令仅做后台渲染检查，分别运行并等每个窗口自动关闭。需要前台证据时，请按[前台闪烁复测说明](display-check.md)加上 `--sample-window`，并核对 `valid=true`。先观察自然刷新，再连续请求截图。更新间隔与截图读回延迟属于两个不同阶段。应用截图无法测量显示器硬件亮度。

## 发布文件

使用干净 Git 检出和 Python 3.11 或更新版本。先完成构建，准备依赖缓存，然后运行以下命令。输出目录需要尚不存在。

```powershell
python -B tools/package.py checks/release
```

脚本离线构建，默认将 Rust 编译目录映射为相对路径。对不含空格的 Windows 项目路径，另会启用 MSVC 的路径映射。自定义编译选项时请自行设置对应的路径映射。使用 `tools/notices.py` 汇集本次 Windows 构建的依赖许可。Windows 压缩包只包含 `LumaMusic.exe`、`README.md`、`LICENSE` 和 `THIRD_PARTY_NOTICES.txt`。源码包读取当前 Git 提交及其固定的 miuix-rs 提交。脚本逐个验证压缩包内文件，然后生成 `SHA256SUMS.txt`。
