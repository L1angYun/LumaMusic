# Luma Music 0.7.0 验证记录

2026 年 12 月 30 日，Windows x64，Rust 1.100.0，[miuix-rs 0a6978d](https://github.com/L1angYun/miuix-rs/tree/0a6978df9668da0f806617674bdaec746523289f)，[qm-api-rs 0245f09](https://github.com/YAQMC/qm-api-rs/tree/0245f09606b559005835724e3af0a83b0afe5cb1)。

## 改动

- 音质面板新增「下载当前歌曲」：按当前音质解析上游地址、实时解密 QMCv2 并写入临时 `.part` 文件，成功后原子改名为正式文件；下载中再次点击可取消。
- 移除「个人助手」及相关 Skills 授权、日报和报告界面，保留扫码登录、每日推荐与个人歌单。

## 检查

- `cargo test --offline`：共享核心 `luma-core` 132 项通过，桌面应用 569 项通过，17 项默认跳过。
- `cargo build --release --offline` 通过，无警告。
- `cargo fmt --check` 通过，`python -B tools/test_release_boundary.py` 通过。
- 启动 Release 构建后，QQ 音乐页标签只剩「推荐、手机推荐、搜索、排行榜、本机歌单」，搜索和账号界面不再出现「个人助手」或「个人授权」。

## 下载实测

| 环节 | 结果 |
| --- | --- |
| 入口 | 播放《Over That》后打开音质面板，显示「下载当前歌曲」；点击后后台下载，完成后底部提示完整保存路径 |
| 音质 | 当前选择为臻品母带（5500）；下载文件为 141,248,072 字节的 FLAC，`ffprobe` 识别 duration=205.37 秒、约 5.5 Mbps |
| 目录 | 本机系统策略拒绝普通桌面进程写入 `音乐` 文件夹，Luma 自动回退到 `LumaData\Downloads` 并保存成功；有写入权限的 `音乐\LumaMusic` 路径未在本机实测 |
| 可靠性 | 完成前只写入 `.part` 临时文件；本次成功下载后临时文件已改名为正式文件，源文件首字节为 `fLaC` |

## 限制

- 本次只实测了 5500 母带下载，未逐一验证全部音质档位。
- 未实测下载中途取消和磁盘写满场景；相关失败路径由代码检查覆盖。
- 个人助手的移除只影响 Luma 本地界面与旧 Skills 授权文件，不会改动已保存的扫码登录或歌单。
