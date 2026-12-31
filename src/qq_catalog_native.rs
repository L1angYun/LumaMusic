//! Ordered public playlist metadata. The caller runs this on a worker.
use crate::library::{QqList, QqSong};
use luma_core::{library::ServerBinding, qq};
use qqmusic_api::{ErrorCategory, Song, models::songlist::GetSonglistDetailResponse as Page};
use std::time::{Duration, Instant};

const PAGE_SIZE: usize = 100;
const MAX_PAGES: usize = 100;
const MAX_ROWS: usize = PAGE_SIZE * MAX_PAGES;
const PAGE_TIMEOUT: Duration = Duration::from_secs(12);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(45);
const TIMEOUT: &str = "读取歌单超时，请检查网络后重试";
const INVALID: &str = "QQ 音乐返回的歌单信息不完整，请重新加载或导入歌单文件";
const EMPTY: &str = "没有读到公开歌曲，请检查歌单是否为空或已设为私密";

fn error_message(category: ErrorCategory) -> &'static str {
    match category {
        ErrorCategory::Network => "无法连接 QQ 音乐，请检查网络后重试",
        ErrorCategory::Auth | ErrorCategory::Permission => {
            "无法公开读取此歌单，请改用公开歌单或导入歌单文件"
        }
        ErrorCategory::NotFound => "找不到此歌单，请核对歌单链接",
        ErrorCategory::RateLimit => "读取过于频繁，请稍后再试",
        ErrorCategory::Server => "QQ 音乐服务暂时不可用，请稍后重试",
        _ => INVALID,
    }
}

fn label(value: &str) -> Option<&str> {
    let s = value.trim();
    (!s.is_empty() && s.len() <= 1024 && ServerBinding::is_display_label(s)).then_some(s)
}

pub(super) fn song(row: &Song) -> Option<QqSong> {
    let mid = row.mid.as_str();
    if !(1..=64).contains(&mid.len())
        || !mid.bytes().all(|b| b.is_ascii_alphanumeric())
        || !(0..=86_400).contains(&row.interval)
    {
        return None;
    }
    // The display title often distinguishes a live take from a studio recording.
    let name = label(&row.name);
    let title = if row.title.trim().is_empty() {
        name?
    } else {
        label(&row.title)?
    };
    let mut title = qq::display_title(title, name, None);
    if (1..=i64::from(u16::MAX)).contains(&row.version) && !qq::has_edition_suffix(&title) {
        let edition = match row.version {
            3 => "Live",
            52 => "女声版",
            code => &format!("版本 {code}"),
        };
        title = qq::display_title(&title, None, Some(edition));
    }
    let mut artist = String::new();
    for name in row
        .singer
        .iter()
        .filter_map(|s| label(&s.name).or_else(|| label(&s.title)))
    {
        if !artist.is_empty() {
            artist.push_str(" / ");
        }
        artist.push_str(name);
        if artist.len() > 1024 {
            return None;
        }
    }
    let album_mid = crate::qq_cover::clean_album_mid(&row.album.mid);
    let album_mid = if album_mid.is_empty() {
        crate::qq_cover::clean_album_mid(&row.album.pmid)
    } else {
        album_mid
    };
    Some(QqSong {
        title,
        artist,
        album: label(&row.album.name)
            .or_else(|| label(&row.album.title))
            .unwrap_or_default()
            .into(),
        mid: mid.into(),
        duration: row.interval as f32,
        album_mid,
    })
}

fn interrupted(mut list: QqList, reason: &str) -> Result<QqList, String> {
    if list.songs.is_empty() {
        return Err(reason.into());
    }
    list.partial = true;
    Ok(list)
}

pub(super) fn collect_pages(
    id: i64,
    mut fetch: impl FnMut(i64, i64) -> Result<Page, &'static str>,
) -> Result<QqList, String> {
    let mut list = QqList::new("QQ 音乐歌单".into(), Vec::new());
    list.source_id = Some(id);
    let mut ranges = Vec::<std::ops::Range<usize>>::new();
    let mut expected = None;
    let mut received = 0;
    let mut limit = PAGE_SIZE;
    for number in 1..=MAX_PAGES {
        let page = match fetch(limit as i64, number as i64) {
            Ok(page) => page,
            Err(reason) => return interrupted(list, reason),
        };
        let info = &page.info.base;
        let count = page.songs.len();
        if page.code != 0
            || page.subcode != 0
            || (info.id != 0 && info.id != id)
            || page.total < 0
            || info.songnum < 0
            || page.size < 0
            || page.hasmore < 0
            || count > limit
            || received + count > MAX_ROWS
        {
            return interrupted(list, INVALID);
        }
        if count == 0 {
            return interrupted(list, EMPTY);
        }
        if number == 1
            && let Some(name) = label(&info.title)
        {
            list.name = name.into();
        }
        // Missing counts default to zero in the typed model. Never use a
        // remote total for allocation or let a changed total splice two lists.
        for total in [page.total, info.songnum].into_iter().filter(|&n| n > 0) {
            if expected.is_some_and(|old| old != total) {
                return interrupted(list, "歌单总数发生变化，请重新加载");
            }
            expected = Some(total);
        }
        received += count;
        if expected.is_some_and(|n| n < received as i64) {
            return interrupted(list, INVALID);
        }
        let confirmed_end = expected == Some(received as i64) && page.hasmore == 0;
        // Compare ordered pages, never individual MIDs. An identical final
        // page can be genuine when independently confirmed by the total.
        let rows: Vec<_> = page.songs.iter().filter_map(song).collect();
        if !confirmed_end
            && ranges.iter().any(|range| {
                range.len() == rows.len()
                    && list.songs[range.clone()]
                        .iter()
                        .map(|s| &s.mid)
                        .eq(rows.iter().map(|s| &s.mid))
            })
        {
            return interrupted(list, INVALID);
        }
        let start = list.songs.len();
        list.songs.extend(rows);
        ranges.push(start..list.songs.len());
        // A skipped row still occupied its position in the upstream page.
        list.partial |= list.songs.len() != received
            || (page.size > 0 && page.size != count as i64 && Some(page.size) != expected);
        if confirmed_end || (expected.is_none() && page.hasmore == 0 && count < limit) {
            return if list.songs.is_empty() {
                Err(INVALID.into())
            } else {
                Ok(list)
            };
        }
        if received == MAX_ROWS || expected == Some(received as i64) {
            break;
        }
        if count < limit {
            // get_detail computes (page - 1) * limit. Only a first-page
            // server cap can be adopted without jumping over unseen rows.
            if number != 1 {
                break;
            }
            limit = count;
        }
    }
    interrupted(list, INVALID)
}

pub(crate) fn playlist(id: i64, mut art: impl FnMut(&str)) -> Result<QqList, String> {
    if id <= 0 {
        return Err("无效的歌单编号，请检查分享链接".into());
    }
    let client = super::client()?;
    let runtime = super::runtime()?;
    let start = Instant::now();
    collect_pages(id, |limit, page| {
        let remaining = TOTAL_TIMEOUT.checked_sub(start.elapsed()).ok_or(TIMEOUT)?;
        let result = runtime.block_on(async {
            let request = client
                .songlist
                .get_detail(id, 0, limit, page, false, false, false);
            tokio::time::timeout(remaining.min(PAGE_TIMEOUT), request)
                .await
                .map_err(|_| TIMEOUT)?
                .map_err(|error| error_message(error.category()))
        });
        if page == 1
            && let Ok(data) = &result
            && data.info.base.id == id
            && !data.info.base.picurl.is_empty()
        {
            art(&data.info.base.picurl);
        }
        result
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(mids: &[&str], total: i64, more: bool) -> Page {
        let mut page = Page {
            total,
            size: mids.len() as i64,
            hasmore: i64::from(more),
            songs: mids
                .iter()
                .map(|mid| Song {
                    mid: (*mid).into(),
                    name: "潮声".into(),
                    interval: 181,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        page.info.base.id = 42;
        page.info.base.title = " 测试歌单 ".into();
        page
    }

    #[test]
    fn typed_metadata_preserves_editions_credits_and_confirmed_duplicates() {
        let first: Page = serde_json::from_str(
            r#"{
            "dirinfo":{"tid":42,"dirName":" 春日 ","songNum":4},
            "songlist_size":2,"total_song_num":4,"hasmore":1,
            "songlist":[
                {"mid":"Aa","name":"潮声","title":"潮声 (Live)","version":3,"interval":180,
                 "singer":[{"name":"甲"},{"title":"乙"}],"album":{"name":" 现场 "}},
                {"mid":"Aa","name":"潮声","version":52,"interval":181}
            ]
        }"#,
        )
        .unwrap();
        let list = collect_pages(42, |limit, number| {
            assert_eq!(limit, if number == 1 { PAGE_SIZE as i64 } else { 2 });
            match number {
                1 => Ok(first.clone()),
                2 => Ok(page(&["Aa", "Aa"], 4, false)),
                _ => panic!("unexpected page"),
            }
        })
        .unwrap();
        assert_eq!(list.name, "春日");
        assert_eq!(list.source_id, Some(42));
        assert!(!list.partial);
        assert_eq!(list.songs.len(), 4);
        assert_eq!(list.songs[0].title, "潮声 (Live)");
        assert_eq!(list.songs[0].artist, "甲 / 乙");
        assert_eq!(list.songs[0].album, "现场");
        assert_eq!(list.songs[0].duration, 180.);
        assert_eq!(list.songs[1].title, "潮声 (女声版)");
        assert_eq!(list.songs[2], list.songs[3]);
    }

    #[test]
    fn skips_bad_rows_without_advancing_by_the_filtered_length() {
        let list = collect_pages(42, |limit, number| match number {
            1 => {
                let mut first = page(&["A", "../B", "C", "D", "E"], 7, true);
                first.songs[2].interval = i64::MAX;
                first.songs[3].name = "https://example.invalid".into();
                first.songs[4].interval = -1;
                Ok(first)
            }
            2 => {
                assert_eq!(limit, 5);
                Ok(page(&["B", "A"], 7, false))
            }
            _ => panic!("unexpected page"),
        })
        .unwrap();
        assert!(list.partial);
        let mids: Vec<_> = list.songs.iter().map(|s| s.mid.as_str()).collect();
        assert_eq!(mids, ["A", "B", "A"]);
    }

    #[test]
    fn interruptions_or_unreliable_pages_preserve_only_the_valid_prefix() {
        let mut wrong_id = page(&["C", "D"], 6, true);
        wrong_id.info.base.id = 43;
        for next in [
            Err(TIMEOUT),
            Ok(page(&[], 6, true)),
            Ok(page(&["A", "B"], 6, true)),
            Ok(page(&["C", "D"], 7, true)),
            Ok(page(&["C", "D", "E"], 6, true)),
            Ok(wrong_id),
        ] {
            let list = collect_pages(42, |_, number| match number {
                1 => Ok(page(&["A", "B"], 6, true)),
                2 => next.clone(),
                _ => panic!("unexpected page"),
            })
            .unwrap();
            assert!(list.partial);
            assert_eq!(list.songs.len(), 2);
            assert_eq!(list.songs[1].mid, "B");
        }
    }

    #[test]
    fn conflicting_end_flags_never_turn_into_a_complete_list() {
        let list = collect_pages(42, |_, number| {
            assert_eq!(number, 1);
            Ok(page(&["A", "B"], 2, true))
        })
        .unwrap();
        assert!(list.partial);
        assert_eq!(list.songs.len(), 2);

        let list = collect_pages(42, |_, number| match number {
            1 => Ok(page(&["A", "B"], 3, false)),
            2 => Ok(page(&["C"], 0, false)),
            _ => panic!("unexpected page"),
        })
        .unwrap();
        assert!(!list.partial);
        assert_eq!(list.songs.len(), 3);
    }

    #[test]
    fn empty_or_invalid_first_page_never_creates_a_replacement() {
        assert!(playlist(0, |_| {}).is_err());
        assert_eq!(collect_pages(42, |_, _| Err(TIMEOUT)).unwrap_err(), TIMEOUT);
        assert_eq!(
            collect_pages(42, |_, _| Ok(page(&[], 0, false))).unwrap_err(),
            EMPTY
        );
        assert!(collect_pages(42, |_, _| Ok(page(&[""], 1, false))).is_err());
        assert!(collect_pages(42, |_, _| Ok(page(&["A"; PAGE_SIZE + 1], 0, false))).is_err());
    }

    #[test]
    fn an_untrusted_total_cannot_expand_the_request_budget() {
        let list = collect_pages(42, |limit, number| {
            assert!(number <= MAX_PAGES as i64);
            assert_eq!(limit, PAGE_SIZE as i64);
            let mut data = page(&["A"; PAGE_SIZE], i64::MAX, true);
            data.songs[0].mid = format!("P{number}");
            Ok(data)
        })
        .unwrap();
        assert!(list.partial);
        assert_eq!(list.songs.len(), MAX_ROWS);
    }
}
