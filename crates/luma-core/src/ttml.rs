use crate::lyrics::Line;
use roxmltree::{Document, Node, NodeId, ParsingOptions};
use std::collections::{HashMap, HashSet};

fn timestamp(s: &str) -> Option<f64> {
    let s = s.trim();
    let num = |v: &str| v.parse::<f64>().ok().filter(|x| x.is_finite() && *x >= 0.0);
    let t = if let Some(v) = s.strip_suffix("ms") {
        num(v)? / 1000.0
    } else if let Some(v) = s.strip_suffix('s') {
        num(v)?
    } else if let Some(v) = s.strip_suffix('m') {
        num(v)? * 60.
    } else if let Some(v) = s.strip_suffix('h') {
        num(v)? * 3600.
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
    (t <= f32::MAX as f64).then_some(t)
}

fn explicit_end(n: Node<'_, '_>, begin: f64, origin: f64) -> Option<f64> {
    // 'end' uses the same origin as 'begin', while 'dur' starts at 'begin'.
    // Keep the arithmetic in f64 until the public playback boundary.
    let end = n.attribute("end").and_then(timestamp).map(|t| origin + t);
    let duration = n.attribute("dur").and_then(timestamp);
    [end, duration.map(|d| begin + d)]
        .into_iter()
        .flatten()
        .filter(|&t| t <= f32::MAX as f64 && t > begin)
        .reduce(f64::min)
}

fn playback_end(start: f64, end: Option<f64>) -> Option<f32> {
    end.map(|t| t as f32).filter(|&t| t > start as f32)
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

fn background(n: Node<'_, '_>) -> bool {
    n.tag_name().name() == "span"
        && attribute(n, "role").is_some_and(|roles| {
            roles
                .split_ascii_whitespace()
                .any(|role| role.eq_ignore_ascii_case("x-bg"))
        })
}

#[derive(Clone, Copy)]
struct Interval {
    begin: f64,
    end: Option<f64>,
}

// W3C TTML media time uses the parent's start (par) or the prior sibling's
// end (seq). Apple/AMLL exports instead give each syllable an absolute clock,
// even when the root declares a TTML namespace. Keep ambiguous, unmarked
// lyric fragments on that legacy path. See TTML2 §12.2.4 and §I.2.2.
// https://www.w3.org/TR/ttml2/
fn media_clock(doc: &Document<'_>) -> Option<HashMap<NodeId, Interval>> {
    let root = doc.root_element();
    if root
        .namespaces()
        .any(|ns| ns.uri().contains("apple.com/") || ns.uri().contains("amll"))
        || attribute(root, "timeBase").is_some_and(|base| base != "media")
    {
        return None;
    }
    let explicit = attribute(root, "timeBase") == Some("media")
        || doc
            .descendants()
            .any(|n| matches!(n.attribute("timeContainer"), Some("par" | "seq")));
    if !explicit && root.tag_name().namespace() != Some("http://www.w3.org/ns/ttml") {
        // Some fragments omit xmlns. A zero offset inside a container with
        // a positive start is a clear reset to the local time origin.
        let resets = doc.descendants().any(|n| {
            matches!(n.tag_name().name(), "div" | "p" | "span")
                && n.attribute("begin")
                    .is_some_and(|v| v.trim().ends_with('s') && timestamp(v) == Some(0.))
                && n.parent_element()
                    .and_then(|p| p.attribute("begin"))
                    .and_then(timestamp)
                    .is_some_and(|t| t > 0.)
        });
        if !resets {
            return None;
        }
    }
    if doc.descendants().any(|n| {
        // Bare decimal seconds and mm:ss are common in lyric exports but
        // are not standard TTML clock expressions.
        let lyric_time = n.attribute("begin").is_some_and(|v| {
            let v = v.trim();
            v.bytes().filter(|&b| b == b':').count() == 1
                || v.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        });
        (n.tag_name().name() == "p" && attribute(n, "key").is_some())
            || (!explicit && (lyric_time || background(n) || auxiliary(n).is_some()))
    }) {
        return None;
    }
    // A wholly untimed document has no karaoke cues to put at zero.
    if !doc.descendants().any(|n| {
        matches!(n.tag_name().name(), "body" | "div" | "p" | "span")
            && ["begin", "end", "dur"]
                .iter()
                .any(|key| n.attribute(*key).is_some())
    }) {
        return None;
    }

    fn resolve(
        n: Node<'_, '_>,
        origin: f64,
        limit: f64,
        depth: usize,
        times: &mut HashMap<NodeId, Interval>,
    ) -> Option<f64> {
        if depth >= 64
            || matches!(n.tag_name().name(), "head" | "metadata")
            || auxiliary(n).is_some()
        {
            return None;
        }
        let begin = match n.attribute("begin") {
            Some(raw) => origin + timestamp(raw)?,
            None => origin,
        };
        if begin >= limit || begin > f32::MAX as f64 {
            return None;
        }
        let end = explicit_end(n, begin, origin).map(|t| t.min(limit));
        let child_limit = end.unwrap_or(limit);
        let sequential = n.attribute("timeContainer") == Some("seq");
        let mut next = begin;
        let mut latest = None;
        for child in n.children().filter(Node::is_element) {
            if let Some(t) = resolve(child, next, child_limit, depth + 1, times) {
                if sequential {
                    next = t;
                }
                latest = Some(latest.map_or(t, |previous: f64| previous.max(t)));
            }
        }
        if matches!(n.tag_name().name(), "p" | "span") {
            times.insert(n.id(), Interval { begin, end });
        }
        // A sequence can use the final child to anchor its next sibling.
        // Do not invent a declared line end when the file omitted one.
        end.or(latest)
    }

    let mut times = HashMap::new();
    resolve(root, 0., f64::INFINITY, 0, &mut times);
    Some(times)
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

// The player renders one sung line per row. Keep a word boundary at a TTML
// hard break without introducing a second (legacy translation) line.
fn append_leaf(text: &mut String, n: Node<'_, '_>) {
    if n.is_text() {
        append_text(text, n.text().unwrap_or_default());
    } else if n.tag_name().name() == "br" {
        append_text(text, " ");
    }
}

struct Note {
    kind: Kind,
    priority: u8,
    text: String,
}

// Index 0 is the lead. Subsequent slots follow x-bg spans in document order
// within this paragraph, even if their clocks run earlier than the lead's.
#[derive(Default)]
struct Notes {
    voices: Vec<Vec<Note>>,
}

impl Notes {
    fn read(&mut self, voice: usize, kind: Kind, track: Node<'_, '_>, content: Node<'_, '_>) {
        // Timed transliterations are unswept text. A metadata track can
        // include a separate backing vocal in the same keyed <text>.
        fn collect(n: Node<'_, '_>, depth: usize, mut index: usize, parts: &mut Vec<String>) {
            if depth >= 64 {
                return;
            }
            if depth > 0 && background(n) {
                index = parts.len();
                parts.push(String::new());
            }
            append_leaf(&mut parts[index], n);
            for child in n.children() {
                collect(child, depth + 1, index, parts);
            }
        }
        let mut parts = vec![String::new()];
        collect(content, 0, 0, &mut parts);
        // Show one entry per role. Prefer a Chinese subtitle for this UI
        // and keep the first supplied text when languages are equivalent.
        let priority = if kind == Kind::Romanization {
            0
        } else {
            let lang = attribute(content, "lang")
                .or_else(|| attribute(track, "lang"))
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
        for (i, mut text) in parts.into_iter().enumerate() {
            text.truncate(text.trim_end().len());
            if text.is_empty() {
                continue;
            }
            if self.voices.len() <= voice + i {
                self.voices.resize_with(voice + i + 1, Vec::new);
            }
            self.voices[voice + i].push(Note {
                kind,
                priority,
                text,
            });
        }
    }
}

// Match iTunesMetadata / translations (or transliterations) / track / text
// by the exact key, independently of paragraph order and XML namespace prefix.
fn metadata<'a>(doc: &'a Document<'_>) -> HashMap<&'a str, Notes> {
    let mut linked: HashMap<&str, Notes> = HashMap::new();
    for text in doc.descendants().filter(|n| n.tag_name().name() == "text") {
        let Some(key) = attribute(text, "for").filter(|s| !s.trim().is_empty()) else {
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
        linked.entry(key).or_default().read(0, kind, track, text);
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
    start: f64,
    end: Option<f64>,
}

#[derive(Default)]
struct Row {
    text: String,
    marks: Vec<Mark>,
    interval: Option<Interval>,
}

#[derive(Default)]
struct Paragraph<'a, 'input> {
    rows: Vec<(Node<'a, 'input>, Row)>,
    notes: Notes,
}

impl<'a, 'input> Paragraph<'a, 'input> {
    fn collect(
        &mut self,
        n: Node<'a, 'input>,
        depth: usize,
        parent_begin: Option<f64>,
        mut voice: usize,
        media: Option<&HashMap<NodeId, Interval>>,
    ) {
        if depth >= 64 {
            return;
        }
        if !n.is_element() || n.tag_name().name() == "br" {
            append_leaf(&mut self.rows[voice].1.text, n);
            return;
        }
        if let Some(kind) = auxiliary(n) {
            self.notes.read(voice, kind, n, n);
            return;
        }
        let interval = if let Some(times) = media
            && matches!(n.tag_name().name(), "p" | "span")
        {
            // An element outside its media container has no active interval.
            let Some(&interval) = times.get(&n.id()) else {
                return;
            };
            Some(interval)
        } else {
            None
        };
        // A backing voice has its own clock. Do not append its syllables to
        // the lead, which would make the sweep jump backwards on overlaps.
        let root = depth == 0 || background(n);
        if root {
            voice = self.rows.len();
            self.rows.push((
                n,
                Row {
                    interval,
                    ..Row::default()
                },
            ));
        }
        let row = &mut self.rows[voice].1;
        let start = row.text.len();
        let count = row.marks.len();
        let begin = match (interval, n.attribute("begin")) {
            (Some(t), _) => Some(t.begin),
            (_, Some(s)) => timestamp(s),
            (_, None) if root => None,
            (_, None) => parent_begin,
        };
        let span = !root && n.tag_name().name() == "span";
        let end = match interval {
            Some(t) => t.end,
            None => begin.filter(|_| span).and_then(|t| explicit_end(n, t, 0.)),
        };
        if span
            && let Some(t) = begin
            && (n.attribute("begin").is_some() || end.is_some())
        {
            row.marks.push(Mark {
                offset: start,
                start: t,
                end,
            });
        }
        for child in n.children() {
            self.collect(child, depth + 1, begin, voice, media);
        }
        let row = &mut self.rows[voice].1;
        if row.text[start..].trim().is_empty() {
            row.marks.truncate(count);
        } else if span
            && let Some(end) = end
            && row.marks.len() > count + 1
            && let Some(last) = row.marks.last_mut()
            && end > last.start
        {
            // A timed word may itself be split into syllables. The last
            // syllable can use the wrapper's end if it lacks its own.
            last.end.get_or_insert(end);
        }
    }
}

impl Row {
    fn finish(
        mut self,
        p: Node<'_, '_>,
        fallback: Option<(f64, Option<f32>)>,
        notes: Vec<Note>,
    ) -> Option<(f64, Line)> {
        self.text.truncate(self.text.trim_end().len());
        if self.text.is_empty() {
            return None;
        }
        let mut words = Vec::new();
        let mut word_ends = Vec::new();
        let mut first_word = None;
        let mut end = self.text.len();
        for mark in self.marks.into_iter().rev() {
            if mark.offset >= end {
                continue;
            }
            let word = self.text[mark.offset..end].trim_start_matches(' ');
            if !word.is_empty() {
                first_word = Some(mark.start);
                words.push((mark.start as f32, word.to_owned()));
                word_ends.push(playback_end(mark.start, mark.end));
                end -= word.len();
            }
        }
        let time = match p.attribute("begin") {
            Some(s) => self.interval.map(|t| t.begin).or_else(|| timestamp(s)),
            None => None,
        }
        .or(first_word)
        .or_else(|| self.interval.map(|t| t.begin))
        .or_else(|| fallback.map(|(start, _)| start))?;
        if end > 0 && !words.is_empty() {
            words.push((time as f32, self.text[..end].to_owned()));
            word_ends.push(None);
        }
        words.reverse();
        word_ends.reverse();
        let (translation, romanization) = companions(&self.text, notes);
        let end = match self.interval {
            Some(t) => t.end,
            None => explicit_end(p, time, 0.),
        };
        let end = playback_end(time, end).or_else(|| {
            // Only an untimed backing part needs the containing line's end.
            fallback
                .and_then(|(_, end)| end)
                .filter(|&t| words.is_empty() && t > time as f32)
        });
        Some((
            time,
            Line {
                time: time as f32,
                end,
                text: self.text,
                words,
                word_ends,
                translation,
                romanization,
            },
        ))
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
    let s = s.trim_start_matches('\u{feff}').trim();
    let Ok(doc) = Document::parse_with_options(s, opts) else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    let mut linked = metadata(&doc);
    let media = media_clock(&doc);
    for p in doc.descendants().filter(|n| n.tag_name().name() == "p") {
        if p.ancestors().skip(1).take(64).enumerate().any(|(i, n)| {
            i == 63
                || auxiliary(n).is_some()
                || matches!(n.tag_name().name(), "head" | "p" | "metadata")
        }) {
            continue;
        }
        let mut paragraph = Paragraph::default();
        paragraph.collect(p, 0, None, 0, media.as_ref());
        if paragraph
            .rows
            .iter()
            .all(|(_, row)| row.text.trim().is_empty())
        {
            continue;
        }
        let mut inline = paragraph.notes.voices.into_iter();
        let mut keyed = attribute(p, "key")
            .and_then(|key| linked.remove(key))
            .unwrap_or_default()
            .voices
            .into_iter();
        let mut fallback = None;
        for (i, (root, row)) in paragraph.rows.into_iter().enumerate() {
            let mut notes = inline.next().unwrap_or_default();
            if let Some(extra) = keyed.next() {
                notes.extend(extra);
            }
            let line = row.finish(root, fallback, notes);
            if i == 0 {
                // A paragraph may contain only a backing part. Its own
                // begin/end can still anchor a completely untimed child.
                fallback = line
                    .as_ref()
                    .map(|(time, l)| (*time, l.end))
                    .or_else(|| {
                        let t = media.as_ref()?.get(&p.id())?;
                        Some((t.begin, playback_end(t.begin, t.end)))
                    })
                    .or_else(|| {
                        let time = p.attribute("begin").and_then(timestamp)?;
                        Some((time, playback_end(time, explicit_end(p, time, 0.))))
                    });
            }
            lines.extend(line);
        }
    }
    lines.sort_by(|a, b| a.0.total_cmp(&b.0));
    lines.into_iter().map(|(_, line)| line).collect()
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
    fn media_offsets_follow_their_container_and_keep_overlapping_phrases() {
        let v = parse(
            r#"<tt xmlns="http://www.w3.org/ns/ttml">
              <body begin="1m" dur="10s"><div begin="2s" dur="5s">
                <p begin="500ms" end="4s">
                  <span begin="250ms" end="1s">甲</span>
                  <span begin="00:00:01.200" dur="900ms">乙</span>
                  <span begin="4s">超界</span>
                </p>
                <p begin="3.5s" dur="6s">丙</p>
              </div></body></tt>"#,
        );
        assert_eq!(v.len(), 2);
        assert_eq!((v[0].time, v[0].end), (62.5, Some(66.)));
        assert_eq!(v[0].text, "甲乙");
        assert_eq!(v[0].words, [(62.75, "甲".into()), (63.7, "乙".into())]);
        assert_eq!(v[0].word_ends, [Some(63.5), Some(64.6)]);
        // The second phrase overlaps the first and is clipped by the div.
        assert_eq!((v[1].time, v[1].end), (65.5, Some(67.)));
    }

    #[test]
    fn unqualified_zero_offsets_reset_a_local_clock_but_untimed_xml_has_no_cues() {
        let v = parse(
            r#"<tt><body><div begin="12s"><p begin="0s" dur="2s">
               <span begin="0ms" end="750ms">甲</span><span begin="1s" end="2s">乙</span>
            </p></div></body></tt>"#,
        );
        assert_eq!((v[0].time, v[0].end), (12., Some(14.)));
        assert_eq!(v[0].words, [(12., "甲".into()), (13., "乙".into())]);
        assert_eq!(v[0].word_ends, [Some(12.75), Some(14.)]);
        assert!(
            parse(r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><p>甲</p></body></tt>"#)
                .is_empty()
        );
    }

    #[test]
    fn sequences_advance_on_sung_intervals_and_skip_companion_clocks() {
        let v = parse(
            r#"<tt xmlns:m="urn:meta"><body begin="5s"><div timeContainer="seq">
              <p dur="2s" timeContainer="seq">
                <span dur="300ms">甲</span>
                <span m:role="x-translation" dur="9s">壹</span>
                <span begin="100ms" dur="400ms">乙</span>
                <span m:role="x-roman">jia yi</span>
              </p>
              <p begin="500ms" end="2.5s">丙
                <span m:role="x-bg" begin="250ms" dur="1s">
                  <span begin="100ms" end="400ms">丁</span>
                  <span m:role="x-translation">贰</span>
                </span>
              </p>
            </div></body></tt>"#,
        );
        assert_eq!(v.len(), 3);
        assert_eq!((v[0].time, v[0].end), (5., Some(7.)));
        assert_eq!(v[0].words, [(5., "甲".into()), (5.4, "乙".into())]);
        assert_eq!(v[0].word_ends, [Some(5.3), Some(5.8)]);
        assert_eq!(v[0].translation, "壹");
        assert_eq!(v[0].romanization, "jia yi");
        assert_eq!((v[1].time, v[1].end), (7.5, Some(9.5)));
        assert_eq!(v[1].text, "丙");
        assert_eq!((v[2].time, v[2].end), (7.75, Some(8.75)));
        assert_eq!(v[2].words, [(7.85, "丁".into())]);
        assert_eq!(v[2].word_ends, [Some(8.15)]);
        assert_eq!(v[2].translation, "贰");
    }

    #[test]
    fn keyed_lyrics_and_short_lyric_clocks_remain_absolute_in_a_ttml_namespace() {
        for source in [
            r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:i="urn:key" xmlns:ttp="urn:params" ttp:timeBase="media">
               <body><div begin="10s"><p i:key="L1" begin="11s" end="13s">
                 <span begin="11.5s" end="12s">甲</span></p></div></body></tt>"#,
            r#"<tt xmlns="http://www.w3.org/ns/ttml">
               <body><div begin="00:10"><p begin="00:11" end="00:13">
                 <span begin="11.5" end="12">甲</span></p></div></body></tt>"#,
        ] {
            let v = parse(source);
            assert_eq!(v.len(), 1);
            assert_eq!((v[0].time, v[0].end), (11., Some(13.)));
            assert_eq!(v[0].words, [(11.5, "甲".into())]);
            assert_eq!(v[0].word_ends, [Some(12.)]);
        }
    }

    #[test]
    fn durations_round_once_and_close_lyrics_sort_before_clock_rounding() {
        let v = parse(
            r#"<tt>
              <p begin="16384.002s">丙</p><p begin="16384.001s">乙</p>
              <p begin="1001ms" dur="100ms"><span begin="1.001" dur="0.1">甲</span></p>
            </tt>"#,
        );
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].end, Some(1.101));
        assert_eq!(v[0].word_ends, [Some(1.101)]);
        assert_eq!(v[1].time, v[2].time);
        assert_eq!(v[1].text, "乙");
        assert_eq!(v[2].text, "丙");
    }

    #[test]
    fn amll_backing_vocals_keep_their_own_words_notes_and_overlapping_clocks() {
        let v = parse(
            r#"<tt xmlns:ttm="urn:ttm" xmlns:itunes="urn:key"><body><div>
              <p begin="00:01.000" end="00:05.000" itunes:key="L1" ttm:agent="v1">
                <span begin="1.1" end="2.2">甲</span>
                <span ttm:role="x-bg" begin="1.5" end="3">
                  <span begin="1.6" end="2">(丙</span><span begin="2" end="3">丁)</span>
                  <span ttm:role="x-translation">背声</span>
                  <span ttm:role="x-roman">bing ding</span>
                </span>
                <span begin="2.2" end="4.5">乙</span>
                <span ttm:role="x-translation">主声</span>
                <span ttm:role="x-roman">jia yi</span>
              </p>
              <p begin="2.5" end="6" ttm:agent="v2">戊</p>
            </div></body></tt>"#,
        );
        assert_eq!(v.len(), 3);
        assert_eq!((v[0].time, v[0].end), (1., Some(5.)));
        assert_eq!(v[0].text, "甲乙");
        assert_eq!(v[0].words, [(1.1, "甲".into()), (2.2, "乙".into())]);
        assert_eq!(v[0].word_ends, [Some(2.2), Some(4.5)]);
        assert_eq!(v[0].translation, "主声");
        assert_eq!(v[0].romanization, "jia yi");
        assert_eq!((v[1].time, v[1].end), (1.5, Some(3.)));
        assert_eq!(v[1].text, "(丙丁)");
        assert_eq!(v[1].words, [(1.6, "(丙".into()), (2., "丁)".into())]);
        assert_eq!(v[1].word_ends, [Some(2.), Some(3.)]);
        assert_eq!(v[1].translation, "背声");
        assert_eq!(v[1].romanization, "bing ding");
        assert_eq!((v[2].time, v[2].end), (2.5, Some(6.)));
        assert_eq!(v[2].text, "戊");
    }

    #[test]
    fn keyed_background_notes_follow_source_order_before_sorting() {
        let v = parse(
            r#"<tt xmlns:m="urn:meta"><head><metadata>
              <translations><translation xml:lang="en">
                <text for="L1">Lead<span m:role="x-bg">First</span><span m:role="x-bg">Second</span></text>
                <text m:for="L1" xml:lang="zh-Hans">主<br/>声<span m:role="x-bg">和一</span><span m:role="x-bg">和二</span></text>
              </translation></translations>
              <transliterations><transliteration>
                <text for="L1"><span begin="0">jia</span><br/>yi<span m:role="x-bg"><span begin="99">bing</span></span></text>
              </transliteration></transliterations>
            </metadata></head><body>
              <p m:key="L1" begin="1" end="5"><span begin="1">甲</span><br/><span begin="2">乙</span>
                <span m:role="x-bg"><span begin="3" dur="1s">丙</span></span>
                <span m:role="x-bg"><span begin="1.25" dur="250ms">丁</span></span>
              </p>
            </body></tt>"#,
        );
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].text, "甲 乙");
        assert_eq!(v[0].words, [(1., "甲 ".into()), (2., "乙".into())]);
        assert_eq!(v[0].translation, "主 声");
        assert_eq!(v[0].romanization, "jia yi");
        assert_eq!((v[1].time, v[1].end), (1.25, None));
        assert_eq!(v[1].text, "丁");
        assert_eq!(v[1].translation, "和二");
        assert!(v[1].romanization.is_empty());
        assert_eq!(v[1].word_ends, [Some(1.5)]);
        assert_eq!((v[2].time, v[2].end), (3., None));
        assert_eq!(v[2].text, "丙");
        assert_eq!(v[2].translation, "和一");
        assert_eq!(v[2].romanization, "bing");
        assert_eq!(v[2].word_ends, [Some(4.)]);
    }

    #[test]
    fn untimed_backing_parts_inherit_the_paragraph_and_stay_in_order() {
        let v = parse(
            r#"<tt><body>
                <p begin="1" dur="2s">甲<span role="x-bg">乙</span></p>
                <p begin="1" end="2">丙</p>
                <p begin="4" end="5"><span role="x-bg">丁</span></p>
                <p><span begin="6" end="7">戊</span><span role="x-bg">己</span></p>
            </body></tt>"#,
        );
        assert_eq!(v.len(), 6);
        assert_eq!(
            v.iter().map(|l| l.text.as_str()).collect::<String>(),
            "甲乙丙丁戊己"
        );
        assert_eq!((v[1].time, v[1].end), (1., Some(3.)));
        assert_eq!((v[2].time, v[2].end), (1., Some(2.)));
        assert_eq!((v[3].time, v[3].end), (4., Some(5.)));
        assert_eq!((v[5].time, v[5].end), (6., None));
        assert!(v[5].words.is_empty());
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
    fn nested_syllables_keep_explicit_ends_and_use_their_word_end_for_the_last() {
        let v = parse(concat!(
            "\u{feff}  \n",
            r#"<?xml version="1.0"?><tt><body><p begin="1">
                <span begin="1" end="3"><span begin="1">甲</span><span begin="2">乙</span></span>
                <span begin="3" dur="2s"><span begin="3" end="4.5">丙</span></span>
            </p></body></tt>"#,
        ));
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].text, "甲乙丙");
        assert_eq!(
            v[0].words,
            [(1., "甲".into()), (2., "乙".into()), (3., "丙".into())]
        );
        assert_eq!(v[0].word_ends, [None, Some(3.), Some(4.5)]);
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
