//! Read-only, signed-in library queries. Neither entry point accepts an account ID.
use crate::library::QqList;
use luma_core::library::ServerBinding;
use qqmusic_api::{
    ErrorCategory, SongList,
    models::{
        songlist::GetSonglistDetailResponse as Page,
        user::{UserCreatedSonglistResponse as Created, UserFavSonglistResponse as Favorites},
    },
};
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};
use tokio::runtime::Runtime;

const PER_SOURCE: usize = 250;
const PAGE_SIZE: usize = 50;
const SIGN_IN: &str = "请重新登录 QQ 音乐后再试";
const TIMEOUT: &str = "读取 QQ 音乐超时，请稍后再试";

#[derive(Default)]
pub(crate) struct Directory {
    pub(crate) lists: Vec<(i64, String)>,
    pub(crate) partial: bool,
}

impl Directory {
    fn push(&mut self, list: &SongList, seen: &mut HashSet<i64>) {
        let title = list.title.trim();
        if list.id <= 0
            || title.is_empty()
            || title.len() > 1024
            || !ServerBinding::is_display_label(title)
        {
            self.partial = true;
        } else if seen.insert(list.id) {
            self.lists.push((list.id, title.to_owned()));
        }
    }
}

// Keep one time budget across the lookup and all its pages. SDK errors may
// include request details, so only pass fixed category messages to the UI.
fn read<T>(
    runtime: &Runtime,
    start: Instant,
    request: impl Future<Output = qqmusic_api::Result<T>>,
) -> Result<T, &'static str> {
    let remaining = Duration::from_secs(40)
        .checked_sub(start.elapsed())
        .ok_or(TIMEOUT)?;
    runtime.block_on(async {
        tokio::time::timeout(remaining.min(Duration::from_secs(12)), request)
            .await
            .map_err(|_| TIMEOUT)?
            .map_err(|e| match e.category() {
                ErrorCategory::Auth => SIGN_IN,
                ErrorCategory::Permission => "当前账号无法读取此内容",
                ErrorCategory::Network => "无法连接 QQ 音乐，请检查网络后重试",
                ErrorCategory::RateLimit => "读取过于频繁，请稍后再试",
                _ => "暂时无法读取 QQ 音乐，请稍后重试",
            })
    })
}

fn collect_lists(
    owned: Result<Created, &'static str>,
    mut favorites: impl FnMut(i64, i64) -> Result<Favorites, &'static str>,
) -> Result<Directory, String> {
    let mut directory = Directory::default();
    let mut seen = HashSet::new();
    let mut failure = owned.as_ref().err().copied();
    if let Ok(owned) = owned {
        let count = owned.playlists.len();
        // The SDK exposes only one created-list response. Its optional
        // finished flag defaults to false, even when the field is absent.
        directory.partial = count > PER_SOURCE
            || owned.total > count as i64
            || (count == PER_SOURCE && owned.total == 0 && !owned.finished);
        for row in owned.playlists.iter().take(PER_SOURCE) {
            if !row.invalid && !owned.deleted_ids.contains(&row.base.id) {
                directory.push(&row.base, &mut seen);
            }
        }
    }

    // Count the original rows, including duplicates shared with the owned
    // lists. A duplicate-only page can still be followed by new entries.
    let mut received = 0_i64;
    let mut total = 0_i64;
    let max_pages = PER_SOURCE / PAGE_SIZE;
    for number in 1..=max_pages {
        let page = match favorites(number as i64, PAGE_SIZE as i64) {
            Ok(page) => page,
            Err(reason) => {
                failure = Some(reason);
                break;
            }
        };
        total = total.max(page.total);
        received += page.playlists.len().min(PAGE_SIZE) as i64;
        directory.partial |= page.playlists.len() > PAGE_SIZE || !page.failed_ids.is_empty();
        for row in page.playlists.iter().take(PAGE_SIZE) {
            if !page.deleted_ids.contains(&row.base.id) && !page.failed_ids.contains(&row.base.id) {
                directory.push(&row.base, &mut seen);
            }
        }
        if page.hasmore == 0 && received >= total {
            // At the cap, a missing total and default hasmore cannot
            // distinguish a complete directory from a truncated one.
            directory.partial |= received == PER_SOURCE as i64 && total == 0;
            break;
        }
        if page.playlists.is_empty() || number == max_pages {
            directory.partial = true;
            break;
        }
    }
    directory.partial |= failure.is_some();
    if directory.partial && directory.lists.is_empty() {
        return Err(failure
            .unwrap_or("没有读到完整的歌单信息，请稍后重试")
            .into());
    }
    Ok(directory)
}

pub(crate) fn mine() -> Result<Directory, String> {
    let client = super::signed_client()?;
    let runtime = super::runtime()?;
    let start = Instant::now();
    let account = client.credential();
    let id = account
        .str_musicid()
        .parse::<i64>()
        .ok()
        .filter(|&n| n > 0)
        .ok_or(SIGN_IN)?;
    let owned = read(
        runtime,
        start,
        client.user.get_created_songlist(id, Some(&account)),
    );
    // Resolve a missing alternate ID only through the same current account.
    let fallback;
    let owner = if account.encrypt_uin.trim().is_empty() {
        fallback = read(
            runtime,
            start,
            client
                .user
                .get_current_profile(&account, qqmusic_api::CancellationToken::new()),
        )
        .and_then(|profile| {
            profile
                .encrypted_uin
                .filter(|s| !s.trim().is_empty())
                .ok_or(SIGN_IN)
        });
        fallback.as_deref().map_err(|&reason| reason)
    } else {
        Ok(account.encrypt_uin.as_str())
    };
    collect_lists(owned, |number, size| {
        read(
            runtime,
            start,
            client
                .user
                .get_fav_songlist(owner?, number, size, Some(&account)),
        )
    })
}

fn daily_list(
    id: i64,
    fetch: impl FnMut(i64, i64) -> Result<Page, &'static str>,
) -> Result<QqList, String> {
    if id <= 0 {
        return Err("暂时没有每日推荐，请稍后重试".into());
    }
    let mut list = super::catalog::collect_pages(id, fetch)?;
    // The daily ID is temporary and scoped to this account. A saved list
    // must never try to refresh it as a stable public playlist.
    list.source_id = None;
    list.name = "每日推荐".into();
    Ok(list)
}

pub(crate) fn daily() -> Result<QqList, String> {
    let client = super::signed_client()?;
    let runtime = super::runtime()?;
    let start = Instant::now();
    let id = read(
        runtime,
        start,
        client
            .recommend
            .get_daily_recommendation(Some(&client.credential())),
    )?
    .songlist_id;
    daily_list(id, |limit, number| {
        read(
            runtime,
            start,
            client
                .songlist
                .get_detail(id, 0, limit, number, false, false, false),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use qqmusic_api::models::user::{UserFavSonglistItem, UserPlaylistSummary};

    fn entry(id: i64, title: &str) -> SongList {
        SongList {
            id,
            title: title.into(),
            ..Default::default()
        }
    }

    fn created(count: usize) -> Created {
        Created {
            playlists: (1..=count)
                .map(|id| UserPlaylistSummary {
                    base: entry(id as i64, "创建"),
                    ..Default::default()
                })
                .collect(),
            total: count as i64,
            finished: true,
            ..Default::default()
        }
    }

    fn favorites(ids: impl IntoIterator<Item = i64>, total: i64, more: bool) -> Favorites {
        Favorites {
            playlists: ids
                .into_iter()
                .map(|id| UserFavSonglistItem {
                    base: entry(id, "收藏"),
                    ..Default::default()
                })
                .collect(),
            total,
            hasmore: i64::from(more),
            ..Default::default()
        }
    }

    #[test]
    fn keep_first_valid_title_per_id_in_service_order() {
        let mut owned = Created::default();
        for (id, title) in [
            (0, "无效"),
            (4, " "),
            (4, "坏\n标题"),
            (4, " 春雨 "),
            (5, "过期"),
        ] {
            owned.playlists.push(UserPlaylistSummary {
                base: entry(id, title),
                invalid: id == 5,
                ..Default::default()
            });
        }
        let directory = collect_lists(Ok(owned), |number, _| {
            assert_eq!(number, 1);
            Ok(Favorites {
                playlists: [4, 1, 2, 3]
                    .into_iter()
                    .map(|id| UserFavSonglistItem {
                        base: entry(id, if id == 4 { "重复记录" } else { "春雨" }),
                        ..Default::default()
                    })
                    .collect(),
                deleted_ids: vec![2],
                failed_ids: vec![3],
                ..Default::default()
            })
        })
        .unwrap();
        assert_eq!(
            directory.lists,
            [(4, "春雨".to_owned()), (1, "春雨".to_owned())]
        );
        assert!(directory.partial);
    }

    #[test]
    fn retain_available_source_or_error_when_no_rows_survive() {
        let owned = collect_lists(Ok(created(1)), |_, _| Err(TIMEOUT)).unwrap();
        assert_eq!(owned.lists, [(1, "创建".to_owned())]);
        assert!(owned.partial);
        let saved = collect_lists(Err(TIMEOUT), |_, _| Ok(favorites([2], 1, false))).unwrap();
        assert_eq!(saved.lists, [(2, "收藏".to_owned())]);
        assert!(saved.partial);
        let none = collect_lists(Ok(created(0)), |_, _| Err(TIMEOUT));
        assert_eq!(none.err().as_deref(), Some(TIMEOUT));
        let empty = collect_lists(Ok(created(0)), |_, _| Ok(Favorites::default())).unwrap();
        assert!(empty.lists.is_empty() && !empty.partial);
    }

    #[test]
    fn interrupted_page_retains_prior_unique_rows_in_order() {
        let directory = collect_lists(Ok(created(1)), |number, _| match number {
            1 => Ok(favorites([1, 1], 6, true)),
            2 => Ok(favorites([3, 2, 3], 6, true)),
            3 => Err(TIMEOUT),
            _ => panic!("continued past failed page"),
        })
        .unwrap();
        assert!(directory.partial);
        let ids: Vec<_> = directory.lists.iter().map(|row| row.0).collect();
        assert_eq!(ids, [1, 3, 2]);
    }

    #[test]
    fn distinguish_known_end_from_overflow_at_each_source_limit() {
        for (extra, more) in [(0, false), (1, false), (0, true)] {
            let owned = created(PER_SOURCE + extra);
            let directory = collect_lists(Ok(owned), |number, size| {
                assert!(number <= (PER_SOURCE / PAGE_SIZE) as i64);
                let first = 1001 + (number - 1) * size;
                Ok(favorites(
                    first..first + size,
                    PER_SOURCE as i64,
                    more || number * size < PER_SOURCE as i64,
                ))
            })
            .unwrap();
            assert_eq!(directory.lists.len(), 2 * PER_SOURCE);
            assert_eq!(directory.lists[PER_SOURCE].0, 1001);
            assert_eq!(directory.partial, extra > 0 || more);
        }
    }

    #[test]
    fn an_empty_continuation_cannot_erase_a_previously_reported_total() {
        let directory = collect_lists(Ok(created(0)), |number, _| match number {
            1 => Ok(favorites([8, 8], 3, false)),
            2 => Ok(Favorites::default()),
            _ => panic!("continued past empty page"),
        })
        .unwrap();
        assert!(directory.partial);
        assert_eq!(directory.lists, [(8, "收藏".to_owned())]);
    }

    #[test]
    fn daily_discards_ephemeral_id_even_for_partial_results() {
        assert!(daily_list(0, |_, _| panic!("invalid ID reached detail lookup")).is_err());
        let list = daily_list(42, |_, page| {
            if page > 1 {
                return Err(TIMEOUT);
            }
            let mut data = Page {
                total: 2,
                hasmore: 1,
                songs: vec![qqmusic_api::Song {
                    mid: "Sample01".into(),
                    name: "春雨".into(),
                    ..Default::default()
                }],
                ..Default::default()
            };
            data.info.base.id = 42;
            data.info.base.title = "临时标题".into();
            Ok(data)
        })
        .unwrap();
        assert_eq!(list.name, "每日推荐");
        assert!(list.source_id.is_none() && list.partial);
        assert_eq!(list.songs.len(), 1);
    }
}
