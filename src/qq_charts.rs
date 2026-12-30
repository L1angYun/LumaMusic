//! Public chart directory and ordered song metadata. Run on a worker.
use super::catalog::song;
use crate::library::QqList;
use luma_core::library::ServerBinding;
use qqmusic_api::{
    ErrorCategory,
    models::top::{TopCategoryResponse, TopDetailResponse, TopSummary},
};
use std::{
    collections::HashSet,
    ops::Range,
    time::{Duration, Instant},
};

const MAX_CHARTS: usize = 200;
const PAGE_SIZE: usize = 100;
const MAX_ROWS: usize = 500;
const REQUEST_TIME: Duration = Duration::from_secs(12);
const TOTAL_TIME: Duration = Duration::from_secs(30);
const TIMEOUT: &str = "读取排行榜超时，请检查网络后重试";
const EMPTY: &str = "暂时没有可查看的公开排行榜，请稍后刷新";
const INVALID: &str = "暂时无法读取这个排行榜，请刷新榜单后重试";

#[derive(Clone, Debug)]
pub(crate) struct Chart {
    pub(crate) id: i64,
    pub(crate) name: String,
    pub(crate) group: String,
    pub(crate) subtitle: String,
}

fn request<T>(
    remaining: Duration,
    future: impl Future<Output = qqmusic_api::Result<T>>,
) -> Result<T, String> {
    super::runtime()?.block_on(async {
        tokio::time::timeout(remaining.min(REQUEST_TIME), future)
            .await
            .map_err(|_| TIMEOUT)?
            .map_err(|error| {
                match error.category() {
                    ErrorCategory::Network => "无法连接 QQ 音乐，请检查网络后重试",
                    ErrorCategory::RateLimit => "读取排行榜过于频繁，请稍后重试",
                    ErrorCategory::NotFound => "排行榜已变更，请刷新榜单后重试",
                    ErrorCategory::Auth | ErrorCategory::Permission => "这个排行榜暂不支持公开查看",
                    _ => INVALID,
                }
                .to_owned()
            })
    })
}

fn label(value: &str) -> Option<&str> {
    let label = value.trim();
    (!label.is_empty() && label.len() <= 512 && ServerBinding::is_display_label(label))
        .then_some(label)
}

fn name(summary: &TopSummary) -> Option<&str> {
    label(&summary.name).or_else(|| label(&summary.title_detail))
}

fn directory(data: TopCategoryResponse) -> Result<Vec<Chart>, String> {
    let mut seen = HashSet::new();
    let mut charts = Vec::new();
    for group in data.group {
        let group_name = label(&group.name).unwrap_or("其他榜单");
        for info in group.toplist {
            let Some(title) = name(&info) else { continue };
            if info.id <= 0 || !seen.insert(info.id) {
                continue;
            }
            let subtitle = [
                &info.title_sub,
                &info.update_time,
                &info.period,
                &info.title_detail,
            ]
            .into_iter()
            .filter_map(|s| label(s))
            .find(|&s| s != title && s != group_name)
            .unwrap_or_default();
            charts.push(Chart {
                id: info.id,
                name: title.into(),
                group: group_name.into(),
                subtitle: subtitle.into(),
            });
            if charts.len() == MAX_CHARTS {
                return Ok(charts);
            }
        }
    }
    if charts.is_empty() {
        return Err(EMPTY.into());
    }
    Ok(charts)
}

pub(crate) fn charts() -> Result<Vec<Chart>, String> {
    let guest = super::fresh()?;
    directory(request(REQUEST_TIME, guest.top.get_category())?)
}

fn collect_chart(
    id: i64,
    title: &str,
    mut fetch: impl FnMut(i64, i64) -> Result<TopDetailResponse, String>,
) -> Result<QqList, String> {
    // A chart is a dated snapshot. Never attach its ID as a playlist source.
    let mut list = QqList::new(label(title).unwrap_or_default().into(), Vec::new());
    list.partial = true;
    let mut size = PAGE_SIZE;
    let mut received = 0;
    let mut expected = None;
    let mut period = String::new();
    let mut updated = String::new();
    let mut pages = Vec::<Range<usize>>::new();
    for page in 1..=10 {
        let data = match fetch(size as i64, page) {
            Ok(data) => data,
            Err(reason) if list.songs.is_empty() => return Err(reason),
            Err(_) => break,
        };
        let info = data.info;
        let count = data.songs.len();
        if count == 0
            || (info.id != 0 && info.id != id)
            || info.total_num < 0
            || (info.total_num > 0 && expected.is_some_and(|n| n != info.total_num))
            || (!period.is_empty() && !info.period.is_empty() && period != info.period)
            || (!updated.is_empty() && !info.update_time.is_empty() && updated != info.update_time)
        {
            break;
        }
        if list.name.is_empty()
            && let Some(title) = name(&info)
        {
            list.name = title.into();
        }
        if !info.period.is_empty() {
            period = info.period;
        }
        if !info.update_time.is_empty() {
            updated = info.update_time;
        }
        if info.total_num > 0 {
            expected = Some(info.total_num);
        }
        if page > 1 && (count > size || expected.is_some_and(|n| n < (received + count) as i64)) {
            break;
        }
        // songInfoList is the ordered set of full records. Preview rows in
        // info.songs do not supply song MIDs and cannot replace missing rows.
        let start = list.songs.len();
        list.songs
            .extend(data.songs.iter().take(MAX_ROWS - received).filter_map(song));
        received += count;
        let intact = list.songs.len() - start == count;
        if intact
            && pages.iter().any(|prior| {
                prior.len() == count
                    && list.songs[prior.clone()]
                        .iter()
                        .map(|s| &s.mid)
                        .eq(list.songs[start..].iter().map(|s| &s.mid))
            })
        {
            // A repeated page can hit the advertised total exactly.
            list.songs.truncate(start);
            break;
        }
        if expected.is_some_and(|n| n <= received as i64) {
            list.partial = expected != Some(received as i64) || list.songs.len() != received;
            break;
        }
        if received >= MAX_ROWS || count > size {
            break;
        }
        if intact {
            pages.push(start..list.songs.len());
        }
        // The SDK computes offset = (page - 1) * size. Only the first page
        // can establish a lower service cap without jumping past a rank.
        if count < size {
            if page != 1 || expected.is_none() {
                break;
            }
            size = count;
        }
    }
    if list.songs.is_empty() {
        return Err(INVALID.into());
    }
    if list.name.is_empty() {
        list.name = "QQ 音乐排行榜".into();
    }
    Ok(list)
}

pub(crate) fn chart(id: i64, title: &str) -> Result<QqList, String> {
    if id <= 0 {
        return Err("无效的排行榜编号，请重新选择榜单".into());
    }
    let guest = super::fresh()?;
    let start = Instant::now();
    collect_chart(id, title, |size, page| {
        let time = TOTAL_TIME.checked_sub(start.elapsed()).ok_or(TIMEOUT)?;
        request(time, guest.top.get_detail(id, size, page, false))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use qqmusic_api::Song;

    fn page(mids: &[&str], total: i64) -> TopDetailResponse {
        TopDetailResponse {
            info: TopSummary {
                id: 7,
                name: " 合成榜单 ".into(),
                period: "2026-01".into(),
                total_num: total,
                ..Default::default()
            },
            songs: mids
                .iter()
                .map(|mid| Song {
                    mid: (*mid).into(),
                    title: "潮声".into(),
                    interval: 180,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn directory_keeps_first_valid_occurrence_and_plain_labels_only() {
        let response = serde_json::from_str(
            r#"{"group":[
                {"groupName":" 流行 ","toplist":[
                    {"topId":0,"title":"无编号"},
                    {"topId":7,"title":"https://example.invalid/"},
                    {"topId":7,"title":" 本周 ","titleSub":"前十","h5JumpUrl":"unused"},
                    {"topId":3,"title":"夏日","titleSub":"夏日","updateTime":"周五更新"}
                ]},
                {"groupName":"a\nb","toplist":[
                    {"topId":7,"title":"重复"},
                    {"topId":9,"titleDetail":"新歌","titleSub":"https://example.invalid/"}
                ]}
            ]}"#,
        )
        .unwrap();
        let items = directory(response).unwrap();
        assert_eq!(items.iter().map(|c| c.id).collect::<Vec<_>>(), [7, 3, 9]);
        assert_eq!(items[0].name, "本周");
        assert_eq!(items[0].group, "流行");
        assert_eq!(items[0].subtitle, "前十");
        assert_eq!(items[1].subtitle, "周五更新");
        assert_eq!(items[2].name, "新歌");
        assert_eq!(items[2].group, "其他榜单");
        assert!(items[2].subtitle.is_empty());
        assert!(directory(TopCategoryResponse::default()).is_err());
    }

    #[test]
    fn reads_real_row_fields_in_order_without_using_preview_ids() {
        let first: TopDetailResponse = serde_json::from_str(
            r#"{"data":{"topId":7,"title":"合成榜单","totalNum":4,
                         "song":[{"songId":456,"singerMid":"notASong"}]},
                "songInfoList":[{"mid":"A","title":"潮声"},{"mid":"B","name":"夜色"}]}"#,
        )
        .unwrap();
        let list = collect_chart(7, "", |size, number| match (size, number) {
            (100, 1) => Ok(first.clone()),
            (2, 2) => Ok(page(&["B", "C"], 4)),
            _ => panic!("unexpected offset"),
        })
        .unwrap();
        assert_eq!(list.name, "合成榜单");
        assert!(!list.partial && list.source_id.is_none());
        let mids: Vec<_> = list.songs.iter().map(|s| s.mid.as_str()).collect();
        assert_eq!(mids, ["A", "B", "B", "C"]);
    }

    #[test]
    fn stops_before_a_replayed_changed_or_failed_page() {
        let mut wrong_chart = page(&["C", "D"], 4);
        wrong_chart.info.id = 8;
        let mut new_period = page(&["C", "D"], 4);
        new_period.info.period = "2026-02".into();
        for next in [
            Err(TIMEOUT.to_owned()),
            Ok(page(&["A", "B"], 4)),
            Ok(page(&[], 4)),
            Ok(page(&["C", "D"], 7)),
            Ok(wrong_chart),
            Ok(new_period),
        ] {
            let list = collect_chart(7, "自选", |_, number| match number {
                1 => Ok(page(&["A", "B"], 4)),
                2 => next.clone(),
                _ => panic!("unexpected page"),
            })
            .unwrap();
            assert!(list.partial && list.source_id.is_none());
            assert_eq!(list.name, "自选");
            assert_eq!(list.songs.len(), 2);
        }
    }

    #[test]
    fn missing_rows_unknown_totals_and_limits_cannot_claim_completeness() {
        assert!(chart(0, "").is_err());
        assert!(collect_chart(7, "", |_, _| Ok(page(&["../bad"], 1))).is_err());
        for total in [0, 2] {
            let list = collect_chart(7, "", |_, _| Ok(page(&["A", "../bad"], total))).unwrap();
            assert!(list.partial);
            assert_eq!(list.songs.len(), 1);
        }
        let list = collect_chart(7, "", |_, number| {
            assert!(number <= 5);
            let mut result = page(&["A"; PAGE_SIZE], i64::MAX);
            result.songs[0].mid = format!("P{number}");
            Ok(result)
        })
        .unwrap();
        assert_eq!(list.songs.len(), MAX_ROWS);
        assert!(list.partial);
    }

    #[test]
    #[ignore = "guest only, public chart metadata"]
    fn native_public_charts() {
        let items = charts().expect("public chart directory unavailable");
        let groups: HashSet<_> = items.iter().map(|c| c.group.as_str()).collect();
        eprintln!("groups={} charts={}", groups.len(), items.len());
        assert!((1..=MAX_CHARTS).contains(&items.len()));
        let list = chart(items[0].id, &items[0].name).expect("public chart unavailable");
        eprintln!(
            "songs={} partial={}",
            list.songs.len(),
            u8::from(list.partial)
        );
        assert!((1..=MAX_ROWS).contains(&list.songs.len()));
        assert!(list.source_id.is_none());
    }
}
