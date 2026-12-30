//! One explicit AMLL lookup for the current QQ playback. No cache or file binding.
use crate::{karaoke::split_translation, library::Line, lyric_sources, ttml};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
};

const MISMATCH: &str = "AMLL 原文或时间与当前版本不一致，已保留原歌词";
const NO_WORDS: &str = "AMLL 暂无适合这个版本的逐字时间";
const CANCELLED: &str = "逐字歌词查询已中断";
const WINDOW: f32 = 0.6;
type Reply = Result<Vec<Line>, String>;

pub(super) struct Job {
    active: Arc<AtomicBool>,
    rx: Receiver<Reply>,
}

impl Drop for Job {
    fn drop(&mut self) {
        // The SDK checks this before sending. A blocking request already in
        // flight can finish, but dropping this receiver also drops its result.
        self.active.store(false, Ordering::Relaxed);
    }
}

impl Job {
    pub(super) fn start(ctx: &egui::Context, mid: &str, base: &[Line]) -> Result<Self, String> {
        if !(1..=64).contains(&mid.len())
            || !mid.bytes().all(|b| b.is_ascii_alphanumeric())
            || (mid.bytes().all(|b| b.is_ascii_digit()) && !mid.parse::<i64>().is_ok_and(|n| n > 0))
        {
            return Err("缺少有效的 QQ 音乐歌曲标识".into());
        }
        if !valid_timeline(base) {
            return Err("现有歌词缺少可靠的逐行时间，已保留原歌词".into());
        }
        if base.iter().any(timed) {
            return Err("当前歌词已有逐字时间".into());
        }
        let (tx, rx) = mpsc::channel();
        let active = Arc::new(AtomicBool::new(true));
        let worker = active.clone();
        let ctx = ctx.clone();
        let mid = mid.to_owned();
        let base = base.to_vec();
        std::thread::Builder::new()
            .name("Luma word timing".into())
            .spawn(move || {
                if !worker.load(Ordering::Relaxed) {
                    return;
                }
                let result = lookup(&mid, base, &worker);
                if worker.load(Ordering::Relaxed) && tx.send(result).is_ok() {
                    ctx.request_repaint();
                }
            })
            .map_err(|_| "无法启动逐字歌词查询")?;
        Ok(Self { active, rx })
    }

    pub(super) fn poll(&self) -> Option<Result<Vec<Line>, String>> {
        if !self.active.load(Ordering::Relaxed) {
            return None;
        }
        let result = match self.rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(CANCELLED.into()),
        };
        self.active.store(false, Ordering::Relaxed);
        Some(result)
    }
}

fn lookup(mid: &str, base: Vec<Line>, active: &AtomicBool) -> Reply {
    // Only the exact selected MID goes to AMLL. No numeric fallback, title
    // search, local path, account context or alternative recording.
    let Some(result) = lyric_sources::amll(mid, None, active)? else {
        return Err("AMLL 未收录当前 QQ 音乐版本".into());
    };
    if !active.load(Ordering::Relaxed) {
        return Err(CANCELLED.into());
    }
    if (!result.song.mid.is_empty() && result.song.mid != mid) || !compatible_id(&result.raw, mid) {
        return Err(MISMATCH.into());
    }
    merge(base, ttml::parse(&result.raw))
}

// The source reader returns credits but may not expose the optional QQ
// identifiers. A contradictory TTML header vetoes even an exact-path hit.
// A decimal song ID cannot prove or disprove an alphanumeric song MID.
fn compatible_id(raw: &str, mid: &str) -> bool {
    let Ok(doc) = roxmltree::Document::parse_with_options(
        raw,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 100_000,
        },
    ) else {
        return false;
    };
    let numeric = mid.bytes().all(|b| b.is_ascii_digit());
    let mut declared = false;
    for meta in doc
        .root_element()
        .children()
        .filter(|n| n.tag_name().name() == "head")
        .flat_map(|n| n.descendants())
        .filter(|n| n.tag_name().name() == "meta")
    {
        let key = meta.attribute("key").unwrap_or_default();
        if !key.eq_ignore_ascii_case("qqMusicMid") && !key.eq_ignore_ascii_case("qqMusicId") {
            continue;
        }
        let value = meta.attribute("value").unwrap_or_default().trim();
        if value.is_empty() || numeric != value.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if value == mid {
            return true;
        }
        declared = true;
    }
    !declared
}

fn valid_time(t: f32) -> bool {
    (0.0..=86_400.0).contains(&t)
}

fn valid_timeline(lines: &[Line]) -> bool {
    if lines.len() > 4096 || lines.windows(2).any(|p| p[0].time > p[1].time) {
        return false;
    }
    let mut bytes = 0usize;
    let mut marks = 0usize;
    for line in lines {
        marks += line.words.len().max(line.word_ends.len());
        bytes += line.text.len() + line.translation.len() + line.romanization.len();
        if marks > 50_000 || !valid_time(line.time) {
            return false;
        }
        for (_, part) in &line.words {
            bytes += part.len();
        }
        if bytes > 4 * 1024 * 1024 {
            return false;
        }
    }
    true
}

// Keep lexical differences and edition labels. The visible line can carry a
// legacy translation after a separator; never sing that part.
fn glyph(c: char) -> Option<char> {
    (!c.is_whitespace() && !",.;:!?，。！？、；：…".contains(c)).then(|| c.to_ascii_lowercase())
}

fn valid_end(line: &Line) -> bool {
    line.end
        .is_none_or(|end| valid_time(end) && end > line.time)
}

// The LRC parser may append a second text at the same timestamp. The player
// renders that companion from Line.text, outside the word sweep.
fn sung(line: &Line) -> impl Iterator<Item = &(f32, String)> {
    line.words.iter().take_while(|(_, s)| !s.starts_with(" / "))
}

// Shared by the UI, the request guard and the merger. Validate a row in
// isolation: one bad span should not discard an otherwise usable document.
pub(super) fn timed(line: &Line) -> bool {
    if line.words.len() < 2 || !valid_time(line.time) || !valid_end(line) {
        return false;
    }
    let mut original = split_translation(&line.text).0.chars().filter_map(glyph);
    let mut first = None;
    let mut last = None;
    let mut previous = (line.time - WINDOW).max(0.);
    let mut count = 0;
    for (i, (start, part)) in sung(line).enumerate() {
        if !valid_time(*start)
            || *start < previous
            || line.end.is_some_and(|end| *start >= end)
            || line.word_ends.get(i).copied().flatten().is_some_and(|end| {
                !valid_time(end) || end <= *start || line.end.is_some_and(|limit| end > limit)
            })
        {
            return false;
        }
        for ch in part.chars().filter_map(glyph) {
            if original.next() != Some(ch) {
                return false;
            }
        }
        if part.chars().any(char::is_alphanumeric) {
            first.get_or_insert(*start);
            last = Some(*start);
        }
        previous = *start;
        count += 1;
    }
    original.next().is_none()
        && (line.word_ends.is_empty()
            || line.word_ends.len() == count
            || line.word_ends.len() == line.words.len())
        && first.zip(last).is_some_and(|(a, b)| a < b && b > line.time)
}

fn index(lines: &[Line]) -> HashMap<String, Vec<usize>> {
    let mut by_text = HashMap::<String, Vec<usize>>::new();
    for (i, line) in lines.iter().enumerate() {
        let key: String = split_translation(&line.text)
            .0
            .chars()
            .filter_map(glyph)
            .collect();
        if key.chars().any(char::is_alphanumeric) {
            by_text.entry(key).or_default().push(i);
        }
    }
    by_text
}

fn unique(lines: &[Line], ids: &[usize], cue: f32) -> Option<usize> {
    let start = ids.partition_point(|&i| lines[i].time < cue - WINDOW);
    let end = ids.partition_point(|&i| lines[i].time <= cue + WINDOW);
    (end == start + 1).then(|| ids[start])
}

// The renderer counts characters in the timed fragments. Project genuine
// boundaries onto the original UTF-8 text so its punctuation, casing and
// spacing are preserved. Never interpolate, stretch or invent timestamps.
fn project(target: &mut Line, source: &Line, next: Option<f32>) -> bool {
    if !timed(source) || !valid_end(target) {
        return false;
    }
    let original = split_translation(&target.text).0;
    let mut chars = original
        .char_indices()
        .filter_map(|(i, c)| Some((i, glyph(c)?)));
    let mut marks = Vec::new();
    for (i, (start, part)) in sung(source).enumerate() {
        if let Some(end) = source.word_ends.get(i).copied().flatten()
            && target.end.is_some_and(|limit| end > limit)
        {
            return false;
        }
        let mut offset = None;
        for c in part.chars().filter_map(glyph) {
            let Some((byte, actual)) = chars.next() else {
                return false;
            };
            if c != actual {
                return false;
            }
            offset.get_or_insert(byte);
        }
        if let Some(byte) = offset
            && part.chars().any(char::is_alphanumeric)
        {
            marks.push((byte, *start, i));
        }
    }
    if chars.next().is_some() || marks.len() < 2 {
        return false;
    }
    let last = marks[marks.len() - 1].1;
    if marks[0].1 >= last
        || marks[0].1 < target.time - WINDOW
        || last <= target.time
        || target.end.is_some_and(|end| last >= end)
        || next.is_some_and(|t| last >= t)
    {
        return false;
    }
    marks[0].0 = 0;
    // Replace a lone whole-line mark only after every new span has matched.
    target.words.clear();
    target.word_ends.clear();
    for (j, &(byte, start, i)) in marks.iter().enumerate() {
        let end = marks.get(j + 1).map_or(original.len(), |mark| mark.0);
        target.words.push((start, original[byte..end].to_owned()));
        if let Some(end) = source.word_ends.get(i) {
            target.word_ends.push(*end);
        }
    }
    true
}

pub(super) fn merge(mut base: Vec<Line>, mut source: Vec<Line>) -> Reply {
    if !valid_timeline(&source) || source.is_empty() {
        return Err(NO_WORDS.into());
    }
    if base.is_empty() {
        let mut genuine = false;
        for line in &mut source {
            if timed(line) {
                genuine = true;
                let count = sung(line).count();
                line.words.truncate(count);
                line.word_ends.truncate(count);
            } else {
                line.words.clear();
                line.word_ends.clear();
                if !valid_end(line) {
                    line.end = None;
                }
            }
        }
        return genuine.then_some(source).ok_or_else(|| NO_WORDS.into());
    }
    if !valid_timeline(&base) {
        return Err(MISMATCH.into());
    }
    let left = index(&base);
    let right = index(&source);
    let mut pairs = Vec::new();
    for (text, rows) in &left {
        let Some(candidates) = right.get(text) else {
            continue;
        };
        for &i in rows {
            if let Some(j) = unique(&source, candidates, base[i].time)
                && unique(&base, rows, source[j].time) == Some(i)
            {
                pairs.push((i, j));
            }
        }
    }
    // One shared refrain is weak evidence. Require an ordered majority in
    // BOTH documents; allow extra credits, backing vocals and missing rows.
    pairs.sort_unstable();
    let count = |map: &HashMap<String, Vec<usize>>| map.values().map(Vec::len).sum::<usize>();
    if 2 * pairs.len() <= count(&left).max(count(&right))
        || pairs.windows(2).any(|p| p[0].1 >= p[1].1)
    {
        return Err(MISMATCH.into());
    }
    let mut added = false;
    for (i, j) in pairs {
        if !timed(&base[i]) {
            let next = base.get(i + 1).map(|line| line.time);
            added |= project(&mut base[i], &source[j], next);
        }
    }
    added.then_some(base).ok_or_else(|| NO_WORDS.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(time: f32, text: &str) -> Line {
        Line {
            time,
            text: text.into(),
            ..Default::default()
        }
    }

    fn marked(time: f32, left: &str, right: &str) -> Line {
        Line {
            words: vec![(time, left.into()), (time + 0.4, right.into())],
            word_ends: vec![Some(time + 0.3), Some(time + 0.8)],
            ..plain(time, &format!("{left}{right}"))
        }
    }

    #[test]
    fn projects_onto_exact_visible_text_and_preserves_companions() {
        let mut original = plain(2.0, "档位， B！ / 注释");
        original.translation = "标注一".into();
        original.romanization = "label".into();
        let mut source = marked(2.1, "档位", "b");
        source.translation = "标注二".into();
        let out = merge(vec![original], vec![source.clone()]).unwrap();
        assert_eq!(out[0].time, 2.0);
        assert_eq!(out[0].text, "档位， B！ / 注释");
        assert_eq!(out[0].translation, "标注一");
        assert_eq!(out[0].romanization, "label");
        assert_eq!(out[0].words[0].1, "档位， ");
        assert_eq!(out[0].words[1], (source.words[1].0, "B！".to_owned()));
        assert_eq!(out[0].word_ends, source.word_ends);
    }

    #[test]
    fn bilingual_lrc_matches_only_the_sung_fragments() {
        let source =
            crate::library::parse_lrc("[00:02.00]<00:02.00>字段<00:02.30>甲\n[00:02.00]来源注释");
        assert_eq!(source[0].words.len(), 3);
        assert!(timed(&source[0]));
        let mut base = plain(2., "字段甲 / 原注释");
        base.translation = "译文".into();
        base.romanization = "roman".into();
        let out = merge(vec![base], source).unwrap();
        assert!(timed(&out[0]));
        assert_eq!(out[0].words.len(), 2);
        assert_eq!(out[0].words[1].1, "甲");
        assert_eq!(out[0].text, "字段甲 / 原注释");
        assert_eq!(out[0].translation, "译文");
        assert_eq!(out[0].romanization, "roman");
    }

    #[test]
    fn whole_line_or_simultaneous_marks_are_replaceable_without_appending() {
        let mut whole = plain(3., "编号甲");
        whole.words.push((3., "编号甲".into()));
        whole.word_ends.push(Some(4.));
        let mut simultaneous = marked(5., "编号", "乙");
        simultaneous.words[1].0 = 5.;
        assert!(!timed(&whole));
        assert!(!timed(&simultaneous));
        assert!(!project(&mut whole, &marked(3., "编号", "错"), None));
        assert_eq!(whole.words.len(), 1);
        assert_eq!(whole.word_ends, [Some(4.)]);
        let source = vec![marked(3., "编号", "甲"), marked(5., "编号", "乙")];
        let out = merge(vec![whole, simultaneous], source.clone()).unwrap();
        for (line, expected) in out.iter().zip(source) {
            assert!(timed(line));
            assert_eq!(line.words, expected.words);
            assert_eq!(line.word_ends, expected.word_ends);
        }
    }

    #[test]
    fn missing_rows_and_existing_marks_are_never_overwritten() {
        let old = marked(5., "项目", "乙");
        let mut other = old.clone();
        other.words[1].0 += 0.1;
        let base = vec![plain(1., "项目甲"), plain(3., "未知项"), old.clone()];
        let out = merge(base, vec![marked(1., "项目", "甲"), other]).unwrap();
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].words.len(), 2);
        assert!(out[1].words.is_empty());
        assert_eq!(out[2].words, old.words);
    }

    #[test]
    fn repeated_text_needs_an_unambiguous_match_in_both_directions() {
        let first = marked(1., "字段", "甲");
        let near = marked(1.2, "字段", "甲");
        let base = plain(1., "字段甲");
        assert!(merge(vec![base.clone()], vec![first.clone(), near]).is_err());
        assert!(
            merge(
                vec![base.clone(), plain(1.2, "字段甲")],
                vec![first.clone()]
            )
            .is_err()
        );
        let last = marked(8., "字段", "甲");
        let out = merge(vec![base, plain(8., "字段甲")], vec![first, last.clone()]).unwrap();
        assert_eq!(out[1].words, last.words);
    }

    #[test]
    fn rejects_sparse_wrong_reordered_and_overlapping_matches() {
        let base = vec![plain(1., "字段甲"), plain(3., "字段乙")];
        let a = marked(1., "字段", "甲");
        assert!(merge(base.clone(), vec![a, marked(3., "字段", "丙")]).is_err());
        assert!(
            merge(
                base,
                vec![marked(3., "字段", "甲"), marked(5., "字段", "乙")]
            )
            .is_err()
        );
        let near = vec![plain(1., "分组甲"), plain(1.2, "分组乙")];
        let reversed = vec![marked(1., "分组", "乙"), marked(1.2, "分组", "甲")];
        assert!(merge(near, reversed).is_err());
        let mut line = plain(1., "编号甲");
        assert!(!project(&mut line, &marked(1., "编号", "甲"), Some(1.2)));
        assert!(line.words.is_empty());
    }

    #[test]
    fn an_empty_base_requires_real_distinct_word_times_and_consistent_text() {
        let timed = marked(2., "单元", "一");
        let result = merge(vec![], vec![timed.clone()]).unwrap();
        assert_eq!(result[0].words, timed.words);
        assert!(merge(vec![], vec![plain(2., "单元一")]).is_err());
        let mut invalid = timed.clone();
        invalid.words[1].0 = invalid.words[0].0;
        assert!(merge(vec![], vec![invalid]).is_err());
        let mut invalid = timed.clone();
        invalid.words[0].0 = f32::NAN;
        assert!(merge(vec![], vec![invalid]).is_err());
        let mut invalid = timed;
        invalid.words[1].1 = "二".into();
        assert!(merge(vec![], vec![invalid]).is_err());
    }

    #[test]
    fn an_empty_base_keeps_the_text_but_checks_every_lines_marks() {
        let mut wrong = marked(3., "字段", "乙");
        wrong.words[1].1 = "错".into();
        wrong.translation = "注解".into();
        wrong.romanization = "note".into();
        let mut late_start = marked(5., "字段", "丙");
        late_start.end = Some(5.2);
        late_start.word_ends.clear();
        let mut late_end = marked(7., "字段", "丁");
        late_end.end = Some(7.5);
        let mut invalid = marked(9., "字段", "戊");
        invalid.words[1].0 = f32::NAN;
        let mut bad_count = marked(11., "字段", "己");
        bad_count.word_ends.pop();
        let mut bad_end = marked(13., "字段", "庚");
        bad_end.end = Some(f32::INFINITY);
        let source = vec![
            marked(1., "字段", "甲"),
            wrong,
            late_start,
            late_end,
            invalid,
            bad_count,
            bad_end,
        ];
        let out = merge(vec![], source).unwrap();
        assert_eq!(out.len(), 7);
        assert!(timed(&out[0]));
        assert_eq!(out[1].text, "字段乙");
        assert_eq!(out[1].translation, "注解");
        assert_eq!(out[1].romanization, "note");
        assert_eq!(out[2].end, Some(5.2));
        assert_eq!(out[6].end, None);
        assert!(
            out[1..]
                .iter()
                .all(|line| { !timed(line) && line.words.is_empty() && line.word_ends.is_empty() })
        );
    }

    #[test]
    fn checks_declared_identifiers_in_their_own_namespace() {
        let xml = r#"<tt><head><meta key="qqMusicMid" value="A01"/>
            <meta key="qqMusicId" value="527"/></head></tt>"#;
        assert!(compatible_id(xml, "A01"));
        assert!(!compatible_id(xml, "a01"));
        assert!(compatible_id(xml, "527"));
        assert!(!compatible_id(xml, "528"));
        assert!(compatible_id("<tt/>", "A01"));
    }

    #[test]
    fn cancellation_and_single_delivery_are_local_to_the_job() {
        let (tx, rx) = mpsc::channel();
        let job = Job {
            active: Arc::new(AtomicBool::new(true)),
            rx,
        };
        assert!(job.poll().is_none());
        tx.send(Err(CANCELLED.into())).unwrap();
        assert!(matches!(job.poll(), Some(Err(_))));
        assert!(job.poll().is_none());
        let (tx, rx) = mpsc::channel();
        let active = Arc::new(AtomicBool::new(true));
        drop(Job {
            active: active.clone(),
            rx,
        });
        assert!(!active.load(Ordering::Relaxed));
        assert!(tx.send(Ok(vec![])).is_err());
    }
}
