# qm-api-rs 接口库、歌单模型和许可

## 桌面接口库

0.11.4 使用 [YAQMC/qm-api-rs 的固定提交](https://github.com/YAQMC/qm-api-rs/tree/0245f09606b559005835724e3af0a83b0afe5cb1) 作为 `qqmusic-api` 依赖。`Cargo.toml` 和 `Cargo.lock` 都固定在 `0245f09606b559005835724e3af0a83b0afe5cb1`，该库按 [GPL-3.0-or-later](https://github.com/YAQMC/qm-api-rs/blob/0245f09606b559005835724e3af0a83b0afe5cb1/LICENSE) 发布。上游 Rust 源码未修改。发布包的第三方声明列有版本、来源与许可。

Luma 在 `src/qq_native.rs` 和同目录的 QQ 模块中调用类型化接口，负责桌面账号确认、歌单、榜单、歌曲元数据、个人推荐和普通音源的选择。二维码的二进制图片通过应用侧传输适配器无损传递，图片只保留在内存中。应用只将账号可用且能直接解码的普通音频交给自己的播放引擎。`src/audio.rs`、原生播放器、歌词界面和可视化由 Luma 实现。

## 歌单模型

Luma Music 的 `crates/luma-core/src/qm_catalog.rs` 改编自 [YAQMC/qm-api-rs](https://github.com/YAQMC/qm-api-rs/tree/2ebb8d6324e72a3130890831fa0d6b6c750a89fe)（`qqmusic-api`）。原作者为 YAQMC/qm-api-rs 项目贡献者。上游版本固定为 `2ebb8d6324e72a3130890831fa0d6b6c750a89fe`。Luma Music 贡献者于 2026-12-28 作出以下修改。

| 上游源码 | 本项目采用的部分与修改 |
| --- | --- |
| [src/models/songlist.rs](https://github.com/YAQMC/qm-api-rs/blob/2ebb8d6324e72a3130890831fa0d6b6c750a89fe/src/models/songlist.rs#L18-L43) | 精简 `GetSonglistDetailResponse`，直接读取 `dirinfo` 或 `info` 中的歌单名，借用 `songlist` 或 `songs` 中的实际条目。省略创建者信息，忽略声明的分页数和条目总数。 |
| [src/models/base.rs](https://github.com/YAQMC/qm-api-rs/blob/2ebb8d6324e72a3130890831fa0d6b6c750a89fe/src/models/base.rs) | 精简 `SongList`、`Song`、`Singer`、`Album` 和字段别名，保留歌手顺序、版本名称及重复行。仅在缺少版本文字时补充版本码对应的标记。 |
| [src/models/mod.rs](https://github.com/YAQMC/qm-api-rs/blob/2ebb8d6324e72a3130890831fa0d6b6c750a89fe/src/models/mod.rs#L144-L162) | 将 `de::lenient_int` 限定为可用 `u16` 表示的非负整数或十进制整数字符串。越界、带小数或无法解析的值按未提供版本码处理。 |

导入 JSON 时，适配器将曲目信息转换成 `QqSong`，沿用 Luma Music 的歌曲标识检查、时长转换和其他导出格式兼容逻辑。公开搜索和个人查询也使用精简后的 `Song` 模型，在缺少文字标记时识别已知的现场版与女声版代码。此模块仅处理目录元数据，不包含上游网络客户端、账号登录、播放或解密代码。

## 访客推荐歌单与新歌

Luma Music 贡献者于 2026-12-28 编写 `src/qq_discovery.rs`，参考了 YAQMC/qm-api-rs 项目贡献者在提交 [`0245f09606b559005835724e3af0a83b0afe5cb1`](https://github.com/YAQMC/qm-api-rs/tree/0245f09606b559005835724e3af0a83b0afe5cb1) 中的[公开 Web 目录说明](https://github.com/YAQMC/qm-api-rs/blob/0245f09606b559005835724e3af0a83b0afe5cb1/docs/modules.md#L13-L29)和数据模型。该版本的[上游许可声明](https://github.com/YAQMC/qm-api-rs/blob/0245f09606b559005835724e3af0a83b0afe5cb1/Cargo.toml#L7)为 `GPL-3.0-or-later`。

| 上游源码 | 本项目采用的部分与修改 |
| --- | --- |
| [src/modules/recommend.rs](https://github.com/YAQMC/qm-api-rs/blob/0245f09606b559005835724e3af0a83b0afe5cb1/src/modules/recommend.rs#L90-L158)、[src/modules/discovery.rs](https://github.com/YAQMC/qm-api-rs/blob/0245f09606b559005835724e3af0a83b0afe5cb1/src/modules/discovery.rs#L16-L24) | 参考 `get_web_songlists` 和 `get_web_newsongs` 的访客查询参数。使用 `ureq` 请求首批 12 份推荐歌单及类型为 5 的新歌列表。 |
| [src/models/recommend.rs](https://github.com/YAQMC/qm-api-rs/blob/0245f09606b559005835724e3af0a83b0afe5cb1/src/models/recommend.rs#L10-L53)、[src/models/discovery.rs](https://github.com/YAQMC/qm-api-rs/blob/0245f09606b559005835724e3af0a83b0afe5cb1/src/models/discovery.rs#L245-L274) | 参考 `WebRecommendedSonglist` 和 `card_cover` 的字段别名，从 `List[].Playlist.basic` 读取歌单编号、标题和创建者，补充播放量和歌曲数。封面地址优先取 `cover.medium_url`，交由独立的封面模块处理。 |
| [src/models/base.rs](https://github.com/YAQMC/qm-api-rs/blob/0245f09606b559005835724e3af0a83b0afe5cb1/src/models/base.rs#L167-L187)、[tests/web_recommendation_contract.rs](https://github.com/YAQMC/qm-api-rs/blob/0245f09606b559005835724e3af0a83b0afe5cb1/tests/web_recommendation_contract.rs#L131-L163) | 将 `songlist` 中的曲目转换为 `QqSong`，校验歌曲 MID，保留服务端顺序、重复条目、歌手、专辑、版本和时长。 |

这两项查询仅发送固定的公开目录参数，不发送账号信息、搜索词或本地曲库数据。该模块不调用个性化首页推荐，也不获取音频。

## 许可证

[上游许可声明](https://github.com/YAQMC/qm-api-rs/blob/2ebb8d6324e72a3130890831fa0d6b6c750a89fe/Cargo.toml#L7)和上述改编文件均采用 GNU General Public License 第 3 版或任何后续版本（SPDX `GPL-3.0-or-later`）。Luma Music 整体按第 3 版分发。完整条款见随附的 `LICENSE` 及[上游许可证](https://github.com/YAQMC/qm-api-rs/blob/2ebb8d6324e72a3130890831fa0d6b6c750a89fe/LICENSE)。本软件不提供任何担保，包括适销性或特定用途适用性的默示担保。
