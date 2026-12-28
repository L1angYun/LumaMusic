# qm-api-rs 歌单模型来源与许可

Luma Music 的 `crates/luma-core/src/qm_catalog.rs` 改编自 [YAQMC/qm-api-rs](https://github.com/YAQMC/qm-api-rs/tree/2ebb8d6324e72a3130890831fa0d6b6c750a89fe)（`qqmusic-api`）。原作者为 YAQMC/qm-api-rs 项目贡献者。上游版本固定为 `2ebb8d6324e72a3130890831fa0d6b6c750a89fe`。Luma Music 贡献者于 2026-12-28 作出以下修改。

| 上游源码 | 本项目采用的部分与修改 |
| --- | --- |
| [src/models/songlist.rs](https://github.com/YAQMC/qm-api-rs/blob/2ebb8d6324e72a3130890831fa0d6b6c750a89fe/src/models/songlist.rs#L18-L43) | 精简 `GetSonglistDetailResponse`，直接读取 `dirinfo` 或 `info` 中的歌单名，借用 `songlist` 或 `songs` 中的实际条目。省略创建者信息，忽略声明的分页数和条目总数。 |
| [src/models/base.rs](https://github.com/YAQMC/qm-api-rs/blob/2ebb8d6324e72a3130890831fa0d6b6c750a89fe/src/models/base.rs) | 精简 `SongList`、`Song`、`Singer`、`Album` 和字段别名，保留歌手顺序、版本名称及重复行。仅在缺少版本文字时补充版本码对应的标记。 |
| [src/models/mod.rs](https://github.com/YAQMC/qm-api-rs/blob/2ebb8d6324e72a3130890831fa0d6b6c750a89fe/src/models/mod.rs#L144-L162) | 将 `de::lenient_int` 限定为可用 `u16` 表示的非负整数或十进制整数字符串。越界、带小数或无法解析的值按未提供版本码处理。 |

导入 JSON 时，适配器将曲目信息转换成 `QqSong`，沿用 Luma Music 的歌曲标识检查、时长转换和其他导出格式兼容逻辑。公开搜索和个人查询也使用精简后的 `Song` 模型，在缺少文字标记时识别已知的现场版与女声版代码。此模块仅处理目录元数据，不包含上游网络客户端、账号登录、播放或解密代码。

## 许可证

[上游许可声明](https://github.com/YAQMC/qm-api-rs/blob/2ebb8d6324e72a3130890831fa0d6b6c750a89fe/Cargo.toml#L7)和上述改编文件均采用 GNU General Public License 第 3 版或任何后续版本（SPDX `GPL-3.0-or-later`）。Luma Music 整体按第 3 版分发。完整条款见随附的 `LICENSE` 及[上游许可证](https://github.com/YAQMC/qm-api-rs/blob/2ebb8d6324e72a3130890831fa0d6b6c750a89fe/LICENSE)。本软件不提供任何担保，包括适销性或特定用途适用性的默示担保。
