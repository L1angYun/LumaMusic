//! Plain-text QRC exports only. All timestamps are absolute milliseconds.

use crate::lyrics::Line;
use roxmltree::{Document, ParsingOptions};

struct Marker {
    start: f32,
    end: Option<f32>,
    len: usize,
}

// Bound each look-ahead so a string of unmatched brackets stays inexpensive.
fn marker(tail: &str, end: u8) -> Option<Marker> {
    let close = tail.bytes().take(32).position(|b| b == end)?;
    let (start, duration) = tail[..close].split_once(',')?;
    let start = start.trim().parse::<u32>().ok()?;
    let duration = duration.trim().parse::<u32>().ok()?;
    // Add in integer milliseconds before rounding to the playback clock.
    // A zero or overflowing duration doesn't invalidate the start or text.
    let seconds = |ms: u32| (ms as f64 / 1000.) as f32;
    let end = start.checked_add(duration).map(seconds);
    let start = seconds(start);
    Some(Marker {
        start,
        end: end.filter(|&t| t > start),
        len: close + 1,
    })
}

fn row(header: Marker, body: &str) -> Option<Line> {
    let body = body.trim();
    let mut words: Vec<(f32, String)> = Vec::new();
    let mut word_ends = Vec::new();
    let mut cursor = 0;
    for (i, _) in body.match_indices('(') {
        let Some(mark) = marker(&body[i + 1..], b')') else {
            continue;
        };
        // In QRC a timing pair follows the syllable it belongs to.
        let part = &body[cursor..i];
        // Exporters may give a separator its own (often zero-length)
        // timing pair. Keep the space in the lyric without turning it
        // into a sung word or moving the phrase end into the next line.
        let syllable = part.trim_start();
        if let Some((_, last)) = words.last_mut() {
            last.push_str(&part[..part.len() - syllable.len()]);
        }
        if !syllable.is_empty() {
            words.push((mark.start, syllable.to_owned()));
            word_ends.push(mark.end);
        }
        cursor = i + 1 + mark.len;
    }
    let tail = &body[cursor..];
    let text = if let Some((_, last)) = words.last_mut() {
        last.push_str(tail);
        last.truncate(last.trim_end().len());
        words
            .iter()
            .map(|(_, word)| word.as_str())
            .collect::<String>()
    } else {
        tail.trim().to_owned()
    };
    (!text.is_empty()).then_some(Line {
        time: header.start,
        end: header.end,
        text,
        words,
        word_ends,
        ..Default::default()
    })
}

fn lines(content: &str) -> Vec<Line> {
    let mut result = Vec::new();
    for line in content.split(['\r', '\n']) {
        // Literal newlines in XML attributes may have been normalized to spaces.
        let mut headers = line
            .match_indices('[')
            .filter_map(|(i, _)| Some((i, marker(&line[i + 1..], b']')?)))
            .peekable();
        while let Some((i, header)) = headers.next() {
            let begin = i + 1 + header.len;
            let end = headers.peek().map_or(line.len(), |h| h.0);
            if let Some(parsed) = row(header, &line[begin..end]) {
                result.push(parsed);
            }
        }
    }
    result.sort_by(|a, b| a.time.total_cmp(&b.time));
    result
}

pub fn parse(text: &str) -> Vec<Line> {
    if text.len() > 4 * 1024 * 1024 || text.contains('\0') {
        return Vec::new();
    }
    let text = text.trim_start_matches('\u{feff}').trim();
    if text.starts_with('[') {
        return lines(text);
    }
    if !text.starts_with('<') || text.contains("<!DOCTYPE") {
        return Vec::new();
    }
    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: 20_000,
    };
    let Ok(doc) = Document::parse_with_options(text, options) else {
        return Vec::new();
    };
    doc.descendants()
        .filter_map(|n| n.attribute("LyricContent"))
        .map(lines)
        .find(|v| !v.is_empty())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn postfix_word_timing() {
        let v = parse("\u{feff}[ti:测试]\n[1200,500]甲(1250,200)乙(1450,250)！");
        assert_eq!((v[0].time, v[0].text.as_str()), (1.2, "甲乙！"));
        assert_eq!(v[0].words, vec![(1.25, "甲".into()), (1.45, "乙！".into())]);
        assert_eq!(v[0].end, Some(1.7));
        assert_eq!(v[0].word_ends, [Some(1.45), Some(1.7)]);
    }

    #[test]
    fn bad_durations_leave_text_and_other_end_times_intact() {
        let v = parse("[1000,0]甲(1000,0)乙(2000,4294967295)丙(3000,500)");
        assert_eq!(v[0].end, None);
        assert_eq!(v[0].text, "甲乙丙");
        assert_eq!(v[0].word_ends, [None, None, Some(3.5)]);
        assert_eq!(v[0].word_ends.len(), v[0].words.len());
    }

    #[test]
    fn timed_spaces_do_not_add_words_or_extend_overlapping_lines() {
        let v = parse(
            "[1500,800]乙(1500,800)\n[1000,1000]A(1000,400) (1400,0)B(1400,600) (2400,0)\n[1000,600]甲(1000,600)",
        );
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].text, "A B");
        assert_eq!(v[0].words, [(1., "A ".into()), (1.4, "B".into())]);
        assert_eq!(v[0].word_ends, [Some(1.4), Some(2.)]);
        assert_eq!((v[0].time, v[0].end), (1., Some(2.)));
        assert_eq!(v[1].text, "甲");
        assert_eq!((v[1].time, v[1].end), (1., Some(1.6)));
        assert_eq!(v[2].text, "乙");
        assert_eq!((v[2].time, v[2].end), (1.5, Some(2.3)));
    }

    #[test]
    fn unmarked_tail_and_spaced_words_preserve_the_display_text() {
        let v = parse("[0,800]甲(0,300)　乙(300,500)！\n[1000,500]丙 丁\n[2000,1] (2000,0)");
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].text, "甲　乙！");
        assert_eq!(v[0].words, [(0., "甲　".into()), (0.3, "乙！".into())]);
        assert_eq!(v[1].text, "丙 丁");
        assert!(v[1].words.is_empty() && v[1].word_ends.is_empty());
    }

    #[test]
    fn xml_attributes_and_invalid_input() {
        let v = parse(
            r#"<QrcInfos><Lyric_1 LyricContent="[3000,50]丙(3000,50)
        [500,300]甲&amp;乙(500,300)"/></QrcInfos>"#,
        );
        assert_eq!(v.len(), 2);
        assert_eq!((v[0].time, v[0].text.as_str()), (0.5, "甲&乙"));
        assert_eq!(v[1].words[0].0, 3.);
        assert!(parse("<!DOCTYPE x><x LyricContent='[0,1]甲(0,1)'/>").is_empty());
        assert!(parse("[x,2]甲(1,2)").is_empty());
        assert!(parse("[0,10]\0").is_empty());
    }
}
