# Luma Music 0.11.6 验证记录

2027 年 1 月 3 日，Windows x64，Rust 1.100.0，[miuix-rs 2fee7ce](https://github.com/L1angYun/miuix-rs/tree/2fee7ce0b9ca8f0dbf605754ac9cd523d12eea10)，[qm-api-rs 0245f09](https://github.com/YAQMC/qm-api-rs/tree/0245f09606b559005835724e3af0a83b0afe5cb1)。0.11.5 的封面动效修复见[上一期记录](verification-18.md)。

## 改动

- 内置 MiSans 4.003（`src/design.rs`、`resources/fonts/`、`src/appearance.rs`、`README.md`、`DESIGN.md`）：Regular、Medium、Bold 三个原字体文件随可执行文件嵌入，启动时直接从内存加载，不再依赖系统已安装的 MiSans；系统字体仅作为缺字或加载失败时的回退，仍然保留微软雅黑作为最后兜底。字体文件不改写字形，随附 `resources/fonts/MiSans-LICENSE.txt`，设置页增加“字体　MiSans（© Xiaomi）”署名并链接到 <https://hyperos.mi.com/font/>。
- 在线更新（`src/update.rs`、`src/app.rs`、`src/appearance.rs`、`src/main.rs`）：启动时或手动检查 GitHub Releases 的最近 15 个版本，只接受非 draft、非 prerelease 的语义化版本并取高于当前版本的最大值。安装包必须命名为 `LumaMusic-<版本>-windows-x64-setup.exe`，大小在 1 B 到 512 MiB 之间，GitHub 资产 `digest` 必须是 `sha256:` 加 64 位十六进制；下载地址必须属于 `https://github.com/L1angYun/LumaMusic/releases/download/` 且以该文件名结尾。发布说明过滤控制字符并截到 8,000 字符。
- 下载与校验：检查、下载在后台线程运行；设置页显示进度、可取消。下载先写入带运行序号的部分文件，核对内容长度与声明大小、流式累计不能超过声明大小，完成后校验 SHA-256 再原子重命名为最终文件；失败或取消会删除部分文件。安装前对最终文件再次核对大小和 SHA-256。下载保存在 `LumaData/updates`，启动检查时会清理残留的安装包与部分文件。界面不接收 URL、哈希或路径，下载只使用最近一次检查留下的已校验包。
- 安装交接：应用退出前以 `/S --dir <当前安装目录> --no-migrate --no-shortcuts --force-close --relaunch --wait-pid <当前进程号>` 启动静默安装程序，并把输出写入 `LumaData/updates/install.log`。安装程序新增 `--relaunch` 与 `--wait-pid <PID>`：等待正在运行的、路径确为当前安装目录 `LumaMusic.exe` 的进程最多 15 秒后开始安装；成功后从安装目录启动新版。保留 `LumaData`，不迁移便携版数据、不改快捷方式。
- 设置页（`src/appearance.rs`）：新增“软件更新”分组，含启动时自动检查开关（写入 `library.json` 的 `check_updates`，每个会话最多自动检查一次）、当前状态、检查/下载/取消/安装并重启按钮、发布说明和版本信息。捕获模式与测试中不启用在线检查。
- 发布输入：`Cargo.toml`、`Cargo.lock`、安装器与卸载器清单升到 0.11.6；`tools/notices.py` 与 `tools/package.py` 收录 MiSans 字体、许可文本与 `docs/verification-19.md`；`README.md` 等发布文档同步 0.11.6 说明。

## 检查

- `cargo fmt --all -- --check`、`cargo check --offline --all-targets` 通过，0 warning。
- `cargo test --offline --workspace`：桌面应用 647 项通过、22 项跳过；`luma-core` 132 项通过；`luma-codec` 313 项通过、9 项跳过；`luma-installer` 1 项通过；合计 **1093 项通过、31 项跳过、0 失败**。更新模块覆盖版本比较、稳定版筛选、资产名与摘要校验、大小/重定向限制、说明截断、SHA-256 与下载清理；设置页测试覆盖更新区和字体署名布局；安装器测试覆盖 `--relaunch` 与 `--wait-pid` 参数解析及非法 PID 拒绝。
- `python -B tools/test_release_boundary.py`：10 项通过；`python -B tools/notices.py checks\tmp\notices-final.txt`：361 crates、255 distinct texts、42 shared references，输出 914,998 字节。
- Release 构建（`tools/package.py` 的 release 参数，路径重映射与 MSVC 确定性编译开启）：`LumaMusic.exe` 58,158,592 字节，SHA-256 `4f3caa4059b676d4934be4baea6baac212e2a100ecab92664305faececadf747`；嵌入该二进制的 0.11.6 安装包 31,068,672 字节，SHA-256 `4a693b77672d3c3672b6c825840d751c7eec5d29c7a524d3b258d0b3b7f0a2c9`；便携包 `LumaMusic-0.11.6-windows-x64.zip` 30,199,612 字节，SHA-256 `2060f0ccf67b47143e399fb732051f34d31d5ba79772abb58b60403a3d9cd93f`。
- 安装器 E2E（`checks/installer-test/e2e.ps1 -Setup <0.11.6 安装包>`，最终发布包）：47 项检查通过、失败 0 项。覆盖静默安装与便携数据迁移、覆盖升级保留数据、文件占用回滚、卸载保留/删除数据、重装后彻底卸载、注册表与快捷方式清理、无临时 worker 残留。测试前备份并移除了本机 0.11.5 的开始菜单/桌面快捷方式与卸载注册表项，测试后原样恢复并核对 `DisplayVersion=0.11.5`、`InstallLocation` 与快捷方式存在。
- 更新交接 E2E（`checks\tmp\relaunch_test.ps1`，最终发布包）：DSH 沙箱会给工作区内的可执行文件受限令牌，工作区内启动的安装程序写 HKCU 会得到 `ERROR_ACCESS_DENIED`，因此把 0.11.6 安装包复制到 `%LOCALAPPDATA%\Temp\luma-e2e-relaunch\` 后从那里运行，安装目标也在 `%TEMP%` 下。先静默安装 0.11.6，再从该目录启动 LumaMusic；带 `--force-close --relaunch --wait-pid <PID>` 启动安装程序，1.8 秒后确认安装程序仍在等待；关闭旧 LumaMusic（PID 35468）后安装程序退出码 0，注册表 `DisplayVersion` 为 0.11.6、`InstallLocation` 为临时安装目录，并观察到新的 `LumaMusic.exe` 进程从该目录启动（PID 19044）。随后关闭测试实例、删除临时目录、恢复本机 0.11.5 注册表与快捷方式，确认没有遗留进程。
- 隔离真实窗口（`checks\tmp\updater-ui2\LumaMusic.exe`，1845×2088，D3D12）：设置页截图确认“软件更新”分组（自动检查开关、更新状态、重试检查按钮）和“字体　MiSans（© Xiaomi）”署名正常显示；版本行显示 `Luma Music 0.11.6`。截图时仓库仍为私有，手动检查显示“尚未找到可用的发布版本”，公开后的在线返回另行核对。

## 实测数据

| 项目 | 数值 |
| --- | ---: |
| MiSans Regular / Medium / Bold | 8,073,152 / 8,052,924 / 7,959,920 字节 |
| MiSans SHA-256（Regular） | `6aa32ded55e110a95be10080e0c322f2382681cd581c5cbb24f4fd4ce96fbb08` |
| MiSans SHA-256（Medium） | `b8b1bdea22256904d05d576aa2e53d8092e5f92ea88ed6d68be6d827a82b402d` |
| MiSans SHA-256（Bold） | `c01078cf5e0ca166672612e29ae8c94f3a6b224d047ffbf3801e33003051ec0e` |
| Release `LumaMusic.exe` | 58,158,592 字节 |
| 0.11.6 安装包 | 31,068,672 字节 |
| 更新交接测试 | 等待成立；安装退出码 0；重启新 PID 19044 |
| 安装器 E2E | 47 通过 / 0 失败 |
| 自动测试 | 1093 通过 / 31 跳过 / 0 失败 |

## 未验证

- **0.11.5 → 0.11.6 的应用内下载并重启整链未在真实旧版安装上执行**：0.11.5 不含更新器。更新模块的版本/资产解析、大小与 SHA-256 校验、下载清理由单元测试覆盖，`--relaunch`/`--wait-pid` 由独立安装交接 E2E 覆盖；首次公开后仍需从真实旧版验证一次完整更新。
- 更新检查与下载未在需要认证的 HTTP(S) 代理、弱网/断点网络、GitHub API 限流下做真实长测；`ureq` 使用环境代理，但本次没有代理抓包证据。
- 发布说明很长时的折叠/滚动、下载进行中的取消按钮和错误状态的多种真实界面组合未逐一截图；设置页主布局与更新区已做窗口截图。
- 安装程序仍未签名；Windows SmartScreen 或未知发布者提示未纳入本轮验证。未运行 Clippy；其它 GPU/DPI 比例、系统缩放和 Windows 版本未人工长测。
