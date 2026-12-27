use crate::library::Line;
use roxmltree::{Document, Node, ParsingOptions};
use std::collections::{HashMap, HashSet};

fn timestamp(s: &str) -> Option<f32> {
    let s = s.trim();
    let num = |v: &str| v.parse::<f64>().ok().filter(|x| x.is_finite() && *x >= 0.0);
    let t = if let Some(v) = s.strip_suffix("ms") {
        num(v)? / 1000.0
    } else if let Some(v) = s.strip_suffix('s') {
        num(v)?
    } else if !s.contains(':') && s.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        // AMLL exports also use decimal seconds without a unit.
        num(s)?
    } else {
        let mut parts = s.rsplit(':');
        let sec = num(parts.next()?)?;
        let min = parts.next()?.parse::<u32>().ok()?;
        let hour = parts.next().map(str::parse::<u32>).transpose().ok()?;
        if sec >= 60.0 || (hour.is_some() && min >= 60) || parts.next().is_some() {
            return None;
        }
        hour.unwrap_or(0) as f64 * 3600.0 + min as f64 * 60.0 + sec
    };
    (t <= f32::MAX as f64).then_some(t as f32)
}

fn explicit_end(n: Node<'_, '_>, begin: f32) -> Option<f32> {
    // As with begin, lyric exports use absolute clocks for end. Only dur
    // is relative. If both are given, the earlier valid limit wins.
    let end = n.attribute("end").and_then(timestamp);
    let duration = n.attribute("dur").and_then(timestamp);
    [end, duration.map(|d| begin + d)]
        .into_iter()
        .flatten()
        .filter(|&t| t.is_finite() && t > begin)
        .reduce(f32::min)
}

fn attribute<'a>(n: Node<'a, '_>, name: &str) -> Option<&'a str> {
    n.attributes().find(|a| a.name() == name).map(|a| a.value())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Translation,
    Romanization,
}

fn auxiliary(n: Node<'_, '_>) -> Option<Kind> {
    attribute(n, "role")?
        .split_ascii_whitespace()
        .find_map(|role| {
            let role = role.to_ascii_lowercase();
            let role = role.strip_prefix("x-").unwrap_or(&role);
            if role.starts_with("roman") || role.starts_with("translit") {
                Some(Kind::Romanization)
            } else if role.starts_with("translat") || role == "trans" {
                Some(Kind::Translation)
            } else {
                None
            }
        })
}

fn append_text(text: &mut String, s: &str) {
    if s.contains(['\n', '\r']) && s.trim().is_empty() {
        return;
    }
    for ch in s.chars() {
        if ch.is_ascii_whitespace() {
            if !text.is_empty() && !text.ends_with(' ') {
                text.push(' ');
            }
        } else {
            text.push(ch);
        }
    }
}

struct Note {
    kind: Kind,
    priority: u8,
    text: String,
}

impl Note {
    fn read(kind: Kind, track: Node<'_, '_>, content: Node<'_, '_>) -> Self {
        // The main timing comes exclusively from the paragraph. Even a
        // word-timed transliteration is a single, unswept companion line.
        let mut text = String::new();
        for part in content.descendants().filter(|n| n.is_text()) {
            append_text(&mut text, part.text().unwrap_or_default());
        }
        text.truncate(text.trim_end().len());
        // Show one entry per role. Prefer a Chinese subtitle for this UI
        // and keep the first supplied text when languages are equivalent.
        let priority = if kind == Kind::Romanization {
            0
        } else {
            let lang = attribute(track, "lang")
                .unwrap_or_default()
                .to_ascii_lowercase();
            let language = if lang.starts_with("zh-hans") || lang == "zh-cn" {
                3
            } else if lang == "zh" || lang.starts_with("zh-") {
                2
            } else {
                u8::from(lang.is_empty())
            };
            language * 2 + u8::from(track.attribute("type") != Some("replacement"))
        };
        Self {
            kind,
            priority,
            text,
        }
    }
}

// Match iTunesMetadata / translations (or transliterations) / track / text
// by the exact key, independently of paragraph order and XML namespace prefix.
fn metadata<'a>(doc: &'a Document<'_>) -> HashMap<&'a str, Vec<Note>> {
    let mut linked: HashMap<&str, Vec<Note>> = HashMap::new();
    for text in doc.descendants().filter(|n| n.tag_name().name() == "text") {
        let Some(key) = text.attribute("for").filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        let Some(track) = text.parent() else { continue };
        let kind = match track.tag_name().name() {
            "translation" => Kind::Translation,
            "transliteration" => Kind::Romanization,
            _ => continue,
        };
        if !track
            .ancestors()
            .take(64)
            .take_while(|n| n.tag_name().name() != "text")
            .any(|n| n.tag_name().name() == "metadata")
        {
            continue;
        }
        linked
            .entry(key)
            .or_default()
            .push(Note::read(kind, track, text));
    }
    linked
}

fn companions(main: &str, mut notes: Vec<Note>) -> (String, String) {
    if notes.is_empty() {
        return Default::default();
    }
    // Inline and metadata versions may differ only in spaces between spans.
    let normalized = |s: &str| {
        s.split_whitespace()
            .collect::<String>()
            .to_ascii_lowercase()
    };
    let mut seen = HashSet::from([normalized(main)]);
    if main.contains(" / ") {
        seen.extend(main.split(" / ").map(normalized));
    }
    let mut translation = String::new();
    let mut romanization = String::new();
    notes.sort_by_key(|n| (n.kind == Kind::Romanization, std::cmp::Reverse(n.priority)));
    for note in notes {
        let target = match note.kind {
            Kind::Translation => &mut translation,
            Kind::Romanization => &mut romanization,
        };
        if target.is_empty() && !note.text.trim().is_empty() && seen.insert(normalized(&note.text))
        {
            *target = note.text;
        }
    }
    (translation, romanization)
}

struct Mark {
    offset: usize,
    start: f32,
    end: Option<f32>,
}

#[derive(Default)]
struct Row {
    text: String,
    marks: Vec<Mark>,
    notes: Vec<Note>,
}

impl Row {
    fn collect(&mut self, n: Node<'_, '_>, depth: usize, parent_begin: Option<f32>) {
        if depth >= 64 {
            return;
        }
        if n.is_text() {
            append_text(&mut self.text, n.text().unwrap_or_default());
            return;
        }
        if !n.is_element() {
            return;
        }
        if let Some(kind) = auxiliary(n) {
            self.notes.push(Note::read(kind, n, n));
            return;
        }
        let start = self.text.len();
        let count = self.marks.len();
        let begin = match n.attribute("begin") {
            Some(s) => timestamp(s),
            None => parent_begin,
        };
        if n.tag_name().name() == "span"
            && let Some(t) = begin
        {
            let end = explicit_end(n, t);
            if n.attribute("begin").is_some() || end.is_some() {
                self.marks.push(Mark {
                    offset: start,
                    start: t,
                    end,
                });
            }
        }
        for child in n.children() {
            self.collect(child, depth + 1, begin);
        }
        if self.text[start..].trim().is_empty() {
            self.marks.truncate(count);
        }
    }

    fn finish(mut self, p: Node<'_, '_>) -> Option<Line> {
        self.text.truncate(self.text.trim_end().len());
        if self.text.is_empty() {
            return None;
        }
        let mut words = Vec::new();
        let mut word_ends = Vec::new();
        let mut end = self.text.len();
        for mark in self.marks.into_iter().rev() {
            if mark.offset >= end {
                continue;
            }
            let word = self.text[mark.offset..end].trim_start_matches(' ');
            if !word.is_empty() {
                words.push((mark.start, word.to_owned()));
                word_ends.push(mark.end);
                end -= word.len();
            }
        }
        let time = p
            .attribute("begin")
            .and_then(timestamp)
            .or_else(|| words.last().map(|w| w.0))?;
        if end > 0 && !words.is_empty() {
            words.push((time, self.text[..end].to_owned()));
            word_ends.push(None);
        }
        words.reverse();
        word_ends.reverse();
        let (translation, romanization) = companions(&self.text, self.notes);
        Some(Line {
            time,
            end: explicit_end(p, time),
            text: self.text,
            words,
            word_ends,
            translation,
            romanization,
        })
    }
}

pub fn parse(s: &str) -> Vec<Line> {
    if s.len() > 4 * 1024 * 1024 {
        return Vec::new();
    }
    let opts = ParsingOptions {
        allow_dtd: false,
        nodes_limit: 100_000,
    };
    let Ok(doc) = Document::parse_with_options(s, opts) else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    let mut linked = metadata(&doc);
    for p in doc.descendants().filter(|n| n.tag_name().name() == "p") {
        if p.ancestors().skip(1).take(64).enumerate().any(|(i, n)| {
            i == 63
                || auxiliary(n).is_some()
                || matches!(n.tag_name().name(), "head" | "p" | "metadata")
        }) {
            continue;
        }
        let mut row = Row::default();
        row.collect(p, 0, None);
        if !row.text.trim().is_empty()
            && let Some(key) = attribute(p, "key")
            && let Some(notes) = linked.remove(key)
        {
            row.notes.extend(notes);
        }
        if let Some(line) = row.finish(p) {
            lines.push(line);
        }
    }
    lines.sort_by(|a, b| a.time.total_cmp(&b.time));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ttml() {
        let s = r#"<tt xmlns:ttm="urn:test"><body><p begin="00:01.200">
        <span begin="1250ms">咕</span> <span begin="1.5s">啾</span>
        <span ttm:role="x-translation">甲</span><span ttm:role="x-roman">乙</span>
        </p><p><span begin="01:02:03.500">嗒</span></p></body></tt>"#;
        let v = parse(s);
        assert_eq!(v.len(), 2);
        assert_eq!((v[0].time, v[0].text.as_str()), (1.2, "咕 啾"));
        assert_eq!(v[0].words, vec![(1.25, "咕 ".into()), (1.5, "啾".into())]);
        assert_eq!(v[0].translation, "甲");
        assert_eq!(v[0].romanization, "乙");
        assert_eq!(v[1].time, 3723.5);
        assert!(v[1].translation.is_empty() && v[1].romanization.is_empty());
        assert!(parse("<tt>").is_empty());
        assert!(parse("<p begin=\"NaNs\">咕</p>").is_empty());
    }

    #[test]
    fn nested_notes_do_not_change_body_timestamps_or_syllables() {
        let v = parse(
            r#"<tt xmlns:m="urn:test"><body>
            <p begin="1" end="3.250">
                <span begin="1" end="2">甲</span><span begin="2" end="3.25">乙</span>
                <span m:role="x-translation" begin="0" end="99">丙丁</span>
                <span m:role="x-roman"><span begin="10">jia </span><span begin="11">yi</span></span>
            </p>
            <p begin="5"><span m:role="x-translation">丙</span></p>
        </body></tt>"#,
        );
        assert_eq!(v.len(), 1);
        let first = &v[0];
        assert_eq!((first.time, first.end), (1., Some(3.25)));
        assert_eq!(first.text, "甲乙");
        assert_eq!(first.words, [(1., "甲".into()), (2., "乙".into())]);
        assert_eq!(first.word_ends, [Some(2.), Some(3.25)]);
        assert_eq!(first.translation, "丙丁");
        assert_eq!(first.romanization, "jia yi");
    }

    #[test]
    fn metadata_is_keyed_not_positional_and_prefers_a_chinese_subtitle() {
        let v = parse(
            r#"<tt xmlns:itunes="urn:test"><head><metadata>
            <iTunesMetadata xmlns="urn:meta">
                <translations>
                    <translation type="subtitle" xml:lang="en"><text for="L1">AB</text></translation>
                    <translation type="subtitle" xml:lang="zh-Hans">
                        <text for="L2">戊</text><text for="L1">丙丁</text><text for="L5">己</text>
                    </translation>
                </translations>
                <transliterations>
                    <transliteration xml:lang="zh-Latn"><text for="L1">
                        <span begin="1" end="2">jia </span>
                        <span begin="2" end="3">yi</span>
                    </text></transliteration>
                </transliterations>
            </iTunesMetadata>
        </metadata></head><body>
            <p itunes:key="L2" begin="5">丁</p>
            <p itunes:key="L1" begin="1">甲乙</p>
            <p itunes:key="L10" begin="8">辛</p>
        </body></tt>"#,
        );
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].translation, "丙丁");
        assert_eq!(v[0].romanization, "jia yi");
        assert!(v[0].words.is_empty() && v[0].word_ends.is_empty());
        assert_eq!(v[1].translation, "戊");
        assert!(v[1].romanization.is_empty());
        assert!(v[2].translation.is_empty() && v[2].romanization.is_empty());
    }

    #[test]
    fn repeated_or_blank_companions_never_create_extra_rows() {
        let v = parse(
            r#"<tt><head><metadata><translations>
            <translation><text for="L1">丙 丁</text></translation>
        </translations></metadata></head><body>
            <p key="L1" begin="1s">甲乙<span role="x-translation">丙丁</span>
                <span role="x-roman">丙 丁</span></p>
            <p begin="2s">AB<span role="x-roman">a b</span><span role="x-translation"> </span></p>
        </body></tt>"#,
        );
        assert_eq!(v[0].translation, "丙丁");
        assert!(v[0].romanization.is_empty());
        assert!(v[1].translation.is_empty() && v[1].romanization.is_empty());
    }

    #[test]
    fn ends_follow_their_spans_and_prefix_after_whitespace_normalization() {
        let v = parse(
            r#"<tt><p begin="1s" dur="00:10.000">甲
            <span begin="2s" dur="500ms">乙</span> <span begin="3s" end="00:09.500">丙</span>
            </p><p end="20s"><span begin="16s" dur="2s" end="19s">丁</span></p></tt>"#,
        );
        assert_eq!(v[0].end, Some(11.));
        assert_eq!(v[0].words.len(), 3);
        assert_eq!(v[0].word_ends, [None, Some(2.5), Some(9.5)]);
        assert_eq!((v[1].time, v[1].end), (16., Some(20.)));
        assert_eq!(v[1].word_ends, [Some(18.)]);
    }

    #[test]
    fn invalid_ends_and_overflowing_durations_are_optional() {
        let v = parse(
            r#"<tt><p begin="1s" end="0s" dur="NaNs">
            <span begin="1s" dur="-4s">甲</span><span begin="2s" end="2s">乙</span>
            <span begin="3s" end="infS" dur="1s">丙</span></p>
            <p begin="2e38s" dur="2e38s">丁</p></tt>"#,
        );
        assert_eq!(v[0].end, None);
        assert_eq!(v[0].word_ends, [None, None, Some(4.)]);
        assert_eq!(v[1].end, None);
    }
}
