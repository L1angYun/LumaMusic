//! Guest-only public album, artist and song metadata.
use super::catalog::song;
use crate::{library::QqList, qq_share::Share, qqmeta::Hit};
use luma_core::library::ServerBinding;
use qqmusic_api::{ErrorCategory, SearchType, Song, models::search::SearchByTypeResponse};
use std::{
    cell::LazyCell,
    ops::Range,
    time::{Duration, Instant},
};

const WORKS_PAGE: usize = 100;
const WORKS_LIMIT: usize = 500;
const SEARCH_PAGE: i64 = 30;
const TIMEOUT: &str = "读取 QQ 音乐目录超时，请检查网络后重试";
const INVALID: &str = "QQ 音乐返回的曲目信息不完整，请稍后重试";
const BAD_LINK: &str = "请使用有效的 QQ 音乐专辑或歌手链接";

fn request<T>(
    timeout: Duration,
    future: impl Future<Output = qqmusic_api::Result<T>>,
) -> Result<T, String> {
    super::runtime()?.block_on(async {
        tokio::time::timeout(timeout.min(Duration::from_secs(12)), future)
            .await
            .map_err(|_| TIMEOUT)?
            .map_err(|error| match error.category() {
                ErrorCategory::Auth | ErrorCategory::Permission => {
                    "这些曲目暂不支持公开查看，请尝试其他专辑或歌手".into()
                }
                ErrorCategory::NotFound => "未找到相关曲目，请核对链接或更换关键词".into(),
                ErrorCategory::BadRequest => INVALID.into(),
                other => super::message(other),
            })
    })
}

fn label(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty() && value.len() <= 1024 && ServerBinding::is_display_label(value))
        .then_some(value)
}

fn valid_mid(value: &str) -> bool {
    (1..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphanumeric())
}

struct Page {
    mid: String,
    total: i64,
    rows: Vec<Song>,
}

fn work_name<'a>(share: &Share, row: &'a Song) -> Option<&'a str> {
    match share {
        Share::Album(_) => label(&row.album.name).or_else(|| label(&row.album.title)),
        Share::Singer(mid) => {
            // A duet's first performer is not necessarily the selected artist.
            let artist = row.singer.iter().find(|s| s.mid == *mid).or_else(|| {
                row.singer
                    .first()
                    .filter(|s| row.singer.len() == 1 && s.mid.is_empty())
            })?;
            label(&artist.name).or_else(|| label(&artist.title))
        }
        _ => None,
    }
}

fn collect_works(
    share: &Share,
    title: &str,
    mut fetch: impl FnMut(i64, i64) -> Result<Page, String>,
) -> Result<QqList, String> {
    let (mid, fallback) = match share {
        Share::Album(mid) => (mid, "专辑曲目"),
        Share::Singer(mid) => (mid, "歌手作品"),
        _ => return Err(BAD_LINK.into()),
    };
    if !valid_mid(mid) {
        return Err(BAD_LINK.into());
    }
    // get_song accepts either a decimal album ID or an album MID. Its
    // response always identifies the album by MID, even for a numeric link.
    let album_id = if matches!(share, Share::Album(_)) && mid.bytes().all(|b| b.is_ascii_digit()) {
        Some(
            mid.parse::<i64>()
                .ok()
                .filter(|&id| id > 0)
                .ok_or(BAD_LINK)?,
        )
    } else {
        None
    };
    let mut identity = if album_id.is_some() {
        String::new()
    } else {
        mid.clone()
    };
    let mut list = QqList::new(label(title).unwrap_or_default().into(), Vec::new());
    list.partial = true;
    let mut received = 0;
    let mut expected = None;
    let mut size = WORKS_PAGE;
    let mut ranges = Vec::<Range<usize>>::new();
    // Also limit calls when a server caps the page size below our request.
    for page in 1..=10 {
        let data = match fetch(size as i64, page) {
            Ok(data) => data,
            Err(reason) if list.songs.is_empty() => return Err(reason),
            Err(_) => break,
        };
        let has_identity = !data.mid.is_empty();
        if has_identity {
            if !valid_mid(&data.mid) || (!identity.is_empty() && data.mid != identity) {
                break;
            }
            identity = data.mid;
        }
        if data.total < 0 || (data.total > 0 && expected.is_some_and(|n| n != data.total)) {
            break;
        }
        if data.total > 0 {
            expected = Some(data.total);
        }
        let count = data.rows.len();
        if count == 0 || expected.is_some_and(|n| n < (received + count) as i64) {
            break;
        }
        let start = list.songs.len();
        // Offsets count all upstream rows, including titles we cannot import.
        for row in data.rows.iter().take(WORKS_LIMIT - received) {
            if matches!(share, Share::Album(_))
                && (album_id.is_some_and(|id| row.album.id != 0 && row.album.id != id)
                    || (!identity.is_empty()
                        && !row.album.mid.is_empty()
                        && row.album.mid != identity))
            {
                continue;
            }
            if !has_identity
                && matches!(share, Share::Singer(_))
                && !row.singer.is_empty()
                && row
                    .singer
                    .iter()
                    .all(|s| !s.mid.is_empty() && s.mid != identity)
            {
                continue;
            }
            if let Some(track) = song(row) {
                if list.name.is_empty()
                    && let Some(name) = work_name(share, row)
                {
                    list.name = name.into();
                }
                list.songs.push(track);
            }
        }
        received += count;
        // A replay can hit the reported total exactly. The SDK supplies no
        // cursor confirming that this page actually started at the requested
        // offset. Compare intact, ordered pages before declaring completion.
        let intact = list.songs.len() - start == count;
        if intact
            && ranges.iter().any(|prior| {
                prior.len() == count
                    && list.songs[prior.clone()]
                        .iter()
                        .map(|s| &s.mid)
                        .eq(list.songs[start..].iter().map(|s| &s.mid))
            })
        {
            list.songs.truncate(start);
            break;
        }
        if expected == Some(received as i64) {
            list.partial = received != list.songs.len();
            break;
        }
        if intact {
            ranges.push(start..list.songs.len());
        }
        if received >= WORKS_LIMIT || count > size {
            break;
        }
        if count < size {
            // Both SDK methods use (page - 1) * size. Only the first page
            // allows adopting a smaller server limit without introducing gaps.
            if page != 1 || expected.is_none() {
                break;
            }
            size = count;
        }
    }
    if list.songs.is_empty() {
        return Err("没有读到公开曲目，请核对链接或稍后重试".into());
    }
    if list.name.is_empty() {
        list.name = fallback.into();
    }
    Ok(list)
}

pub(crate) fn works(share: &Share, title: &str) -> Result<QqList, String> {
    let guest = LazyCell::new(super::fresh);
    let start = Instant::now();
    collect_works(share, title, |size, page| {
        let client = guest.as_ref().map_err(Clone::clone)?;
        let time = Duration::from_secs(30)
            .checked_sub(start.elapsed())
            .ok_or(TIMEOUT)?;
        match share {
            Share::Album(mid) => {
                let result = request(time, client.album.get_song(mid, size, page))?;
                Ok(Page {
                    mid: result.album_mid,
                    total: result.total_num,
                    rows: result.song_list,
                })
            }
            Share::Singer(mid) => {
                let result = request(time, client.singer.get_songs_list(mid, size, page))?;
                Ok(Page {
                    mid: result.singer_mid,
                    total: result.total_num,
                    rows: result.song_list,
                })
            }
            _ => Err(BAD_LINK.into()),
        }
    })
}

fn search_page(query: &str, page: i64) -> Result<SearchByTypeResponse, String> {
    let query = query.trim();
    if query.chars().count() > 120 || label(query).is_none() {
        return Err("请用 120 字以内的歌名、歌手或专辑名搜索".into());
    }
    if page < 1 || page.checked_mul(SEARCH_PAGE).is_none() {
        return Err("搜索页码无效，请重新搜索".into());
    }
    let guest = super::fresh()?;
    // Request plain titles so highlights never become part of a saved title.
    request(
        Duration::from_secs(12),
        guest
            .search
            .search_by_type(query, SearchType::Song, SEARCH_PAGE, page, &[], None, false),
    )
}

fn hits(data: SearchByTypeResponse, page: i64) -> Result<Vec<Hit>, String> {
    if data.song.is_empty() {
        return if data.total_num > (page - 1) * SEARCH_PAGE {
            Err(INVALID.into())
        } else {
            Ok(Vec::new())
        };
    }
    let hits: Vec<_> = data
        .song
        .into_iter()
        .take(SEARCH_PAGE as usize)
        .filter_map(|item| {
            let row = song(&item.base)?;
            Some(Hit {
                album_mid: item.base.album.mid.clone(),
                numeric_id: u64::try_from(item.base.id).ok().filter(|&id| id != 0),
                mid: row.mid,
                title: row.title,
                album: row.album,
                artist: row.artist,
            })
        })
        .collect();
    if hits.is_empty() {
        return Err(INVALID.into());
    }
    Ok(hits)
}

fn page_hits(data: SearchByTypeResponse, page: i64) -> crate::qqmeta::Batch<Vec<Hit>> {
    // Conversion may discard unusable rows. Pagination follows the service's
    // page boundary, not the count left after filtering.
    let end = page.saturating_mul(SEARCH_PAGE);
    let more =
        data.total_num > end || (data.total_num <= 0 && data.song.len() >= SEARCH_PAGE as usize);
    let songs = hits(data, page)?;
    Ok((songs, more))
}

pub(crate) fn song_search(query: &str, page: i64) -> crate::qqmeta::Batch<Vec<Hit>> {
    let native = || page_hits(search_page(query, page)?, page);
    // Some metadata providers cap results at ten and repeat the first ten
    // on every page. Keep the original page boundaries for the full index.
    if page != 1 || !crate::qq_catalog_port::enabled() {
        return native();
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let key = query.to_owned();
    let _ = std::thread::Builder::new()
        .name("QQ catalog matches".into())
        .spawn(move || {
            let _ = tx.send(crate::qq_catalog_port::search(&key, 1));
        });
    let full = native();
    let wait = if full.as_ref().is_ok_and(|(rows, _)| !rows.is_empty()) {
        Duration::from_millis(650)
    } else {
        Duration::from_secs(7)
    };
    let extra = rx
        .recv_timeout(wait)
        .ok()
        .flatten()
        .map(|(songs, _)| songs)
        .unwrap_or_default();
    merge_matches(full, extra)
}

fn merge_matches(
    full: crate::qqmeta::Batch<Vec<Hit>>,
    extra: Vec<Hit>,
) -> crate::qqmeta::Batch<Vec<Hit>> {
    if extra.is_empty() {
        return full;
    }
    let (mut rows, more) = full.unwrap_or_default();
    for hit in extra {
        if let Some(row) = rows.iter_mut().find(|row| row.mid == hit.mid) {
            if row.album_mid.is_empty() {
                row.album_mid = hit.album_mid;
            }
            if row.artist.is_empty() {
                row.artist = hit.artist;
            }
            if row.album.is_empty() {
                row.album = hit.album;
            }
            row.numeric_id = row.numeric_id.or(hit.numeric_id);
            row.title = crate::qq::display_title(&row.title, Some(&hit.title), None);
        } else {
            rows.push(hit);
        }
    }
    Ok((rows, more))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn limited_catalog_hits_enrich_first_page_but_never_control_full_pagination() {
        let hit = |mid: &str, album: &str| Hit {
            mid: mid.into(),
            title: "测试".into(),
            artist: "样本".into(),
            numeric_id: Some(7),
            album_mid: album.into(),
            album: String::new(),
        };
        let (rows, more) = merge_matches(
            Ok((vec![hit("A", ""), hit("B", "Y")], true)),
            vec![hit("A", "X"), hit("C", "Z"), hit("C", "Z")],
        )
        .unwrap();
        assert!(more);
        assert_eq!(
            rows.iter().map(|h| h.mid.as_str()).collect::<Vec<_>>(),
            ["A", "B", "C"]
        );
        assert_eq!(rows[0].album_mid, "X");
        let (rows, more) = merge_matches(Err("offline".into()), vec![hit("B", "Y")]).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(!more);
        assert!(merge_matches(Err("offline".into()), vec![]).is_err());
    }
    use qqmusic_api::{Album, Singer};

    fn row(mid: &str) -> Song {
        Song {
            mid: mid.into(),
            name: "潮声".into(),
            interval: 180,
            album: Album {
                mid: "Album1".into(),
                name: " 春日 ".into(),
                ..Default::default()
            },
            singer: vec![
                Singer {
                    mid: "S1".into(),
                    name: "甲".into(),
                    ..Default::default()
                },
                Singer {
                    mid: "S2".into(),
                    name: "乙".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    fn album(mids: &[&str], total: i64) -> Page {
        Page {
            mid: "Album1".into(),
            total,
            rows: mids.iter().map(|s| row(s)).collect(),
        }
    }

    #[test]
    fn album_keeps_order_across_capped_pages_and_has_no_playlist_id() {
        let list = collect_works(&Share::Album("Album1".into()), "", |size, page| {
            match (size, page) {
                (100, 1) => Ok(album(&["A", "B"], 4)),
                (2, 2) => Ok(album(&["B", "A"], 4)),
                _ => panic!("unexpected page"),
            }
        })
        .unwrap();
        assert_eq!(list.name, "春日");
        assert_eq!(list.source_id, None);
        assert!(!list.partial);
        let mids: Vec<_> = list.songs.iter().map(|s| s.mid.as_str()).collect();
        assert_eq!(mids, ["A", "B", "B", "A"]);
    }

    #[test]
    fn artist_title_uses_the_selected_credit_and_keeps_the_available_prefix() {
        let artist = Share::Singer("S2".into());
        let list = collect_works(&artist, "  ", |_, page| match page {
            1 => Ok(Page {
                mid: "S2".into(),
                total: 20,
                rows: vec![row("A"), row("B")],
            }),
            2 => Err(TIMEOUT.into()),
            _ => panic!("unexpected page"),
        })
        .unwrap();
        assert_eq!(list.name, "乙");
        assert_eq!(list.songs[0].artist, "甲 / 乙");
        assert_eq!(list.songs.len(), 2);
        assert!(list.partial && list.source_id.is_none());
    }

    #[test]
    fn rejects_wrong_targets_and_marks_missing_or_replayed_rows() {
        for share in [
            Share::Song("A".into()),
            Share::Playlist(42),
            Share::Album("0".into()),
            Share::Singer("a/b".into()),
        ] {
            assert!(collect_works(&share, "", |_, _| panic!("unexpected request")).is_err());
        }
        let share = Share::Album("Album1".into());
        let list = collect_works(&share, " 自选 ", |_, _| Ok(album(&["A", "../B"], 2))).unwrap();
        assert_eq!(list.name, "自选");
        assert_eq!(list.songs.len(), 1);
        assert!(list.partial);
        for (mid, total) in [("Wrong", 6), ("Album1", 8), ("Album1", 6)] {
            let list = collect_works(&share, "", |_, number| {
                assert!(number <= 2);
                let mut result = album(&["A", "B"], 6);
                if number == 2 {
                    result.mid = mid.into();
                    result.total = total;
                }
                Ok(result)
            })
            .unwrap();
            assert!(list.partial);
            assert_eq!(list.songs.len(), 2);
        }
    }

    #[test]
    fn repeated_last_page_is_not_proof_of_a_complete_catalog() {
        let share = Share::Album("Album1".into());
        let list = collect_works(&share, "", |_, page| {
            assert!(page <= 2);
            Ok(album(&["A", "B"], 4))
        })
        .unwrap();
        assert!(list.partial);
        assert_eq!(list.songs.len(), 2);

        // A filtered page and a shorter final page can have the same valid
        // MID sequence without being a replay. Keep both occurrences.
        let list = collect_works(&share, "", |_, page| match page {
            1 => Ok(album(&["A", "../bad"], 3)),
            2 => Ok(album(&["A"], 3)),
            _ => panic!("unexpected page"),
        })
        .unwrap();
        assert!(list.partial);
        assert_eq!(list.songs.len(), 2);
    }

    #[test]
    fn bounds_large_catalogs_without_allocating_the_reported_total() {
        let list = collect_works(&Share::Album("Album1".into()), "", |size, number| {
            assert!(number <= 5);
            let mut page = album(&["A"; WORKS_PAGE], i64::MAX);
            page.rows[0].mid = format!("P{number}");
            assert_eq!(size as usize, WORKS_PAGE);
            Ok(page)
        })
        .unwrap();
        assert_eq!(list.songs.len(), WORKS_LIMIT);
        assert!(list.partial);
    }

    #[test]
    fn filtered_entries_cannot_hide_another_page() {
        let mut data: SearchByTypeResponse = serde_json::from_str(
            r#"{"body":{"item_song":[{"mid":"m1","name":"曲目"},{"mid":"../x","name":"无效"}]}}"#,
        )
        .unwrap();
        data.total_num = 62;
        let (visible, more) = page_hits(data, 1).unwrap();
        assert_eq!(visible.len(), 1);
        assert!(more);
    }

    #[test]
    fn search_projects_only_valid_song_metadata_and_positive_song_ids() {
        let data = serde_json::from_str(
            r#"{"body":{"item_song":[
                {"mid":"Aa","id":42,"name":"潮声","version":3,
                 "album":{"name":"现场","id":53},"singer":[{"name":"甲"}]},
                {"mid":"../wrong","id":22,"name":"坏标识"},
                {"mid":"Ab","id":-1,"name":"日出","album":{"id":77}}
            ]}}"#,
        )
        .unwrap();
        let results = hits(data, 1).unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].mid, "Aa");
        assert_eq!(results[0].numeric_id, Some(42));
        assert_eq!(results[0].title, "潮声 (Live)");
        assert_eq!(results[0].album, "现场");
        assert_eq!(results[0].artist, "甲");
        assert_eq!(results[1].numeric_id, None);
        assert!(hits(SearchByTypeResponse::default(), 2).unwrap().is_empty());
        for (query, page) in [
            ("", 1),
            ("https://example.invalid/", 1),
            ("换\n行", 1),
            ("春日", 0),
            ("春日", i64::MAX),
        ] {
            assert!(song_search(query, page).is_err());
        }
    }

    #[test]
    #[ignore = "guest only, public song and album metadata"]
    fn native_public_browse_search_and_album() {
        use std::collections::HashSet;

        let query = "晴天";
        let page = search_page(query, 1).unwrap();
        let album = page
            .song
            .iter()
            .find(|item| valid_mid(&item.base.album.mid) && song(&item.base).is_some())
            .expect("public search should include an album")
            .base
            .album
            .mid
            .clone();
        let (first, more) = page_hits(page, 1).unwrap();
        assert!(more, "the search must be able to fetch page two");
        let (second, _) = song_search(query, 2).unwrap();
        let previous: HashSet<_> = first.iter().map(|s| s.mid.as_str()).collect();
        let current: HashSet<_> = second.iter().map(|s| s.mid.as_str()).collect();
        let added = current.difference(&previous).count();
        eprintln!(
            "guest search page_1={} page_2={} new_unique={} overlap={}",
            first.len(),
            second.len(),
            added,
            current.len() - added,
        );
        // Both pages should include valid metadata for this public term.
        assert_eq!(first.len(), SEARCH_PAGE as usize);
        assert!((1..=SEARCH_PAGE as usize).contains(&second.len()));
        assert!(added > 0, "page two has no new recordings");
        let list = works(&Share::Album(album), "").unwrap();
        eprintln!(
            "guest album works={} partial={}",
            list.songs.len(),
            u8::from(list.partial)
        );
        assert!((1..=WORKS_LIMIT).contains(&list.songs.len()));
        assert!(list.source_id.is_none());
    }

    #[test]
    #[ignore = "guest only, public artist metadata"]
    fn native_public_browse_singer() {
        let list = works(&Share::Singer("0025NhlN2yWrP4".into()), "").unwrap();
        eprintln!(
            "guest singer works={} partial={}",
            list.songs.len(),
            u8::from(list.partial)
        );
        assert!((1..=WORKS_LIMIT).contains(&list.songs.len()));
        assert!(list.source_id.is_none());
    }
}
