//! Plain-text QRC exports only. All timestamps are absolute milliseconds.

use crate::library::Line;
use roxmltree::{Document, ParsingOptions};

// Bound each look-ahead so a string of unmatched brackets stays inexpensive.
fn marker(tail: &str, end: u8) -> Option<(u32, usize)> {
    let close = tail.bytes().take(32).position(|b| b == end)?;
    let (start, duration) = tail[..close].split_once(',')?;
    let start = start.trim().parse::<u32>().ok()?;
    start.checked_add(duration.trim().parse::<u32>().ok()?)?;
    Some((start, close + 1))
}

fn row(start: u32, body: &str) -> Option<Line> {
    let body = body.trim();
    let mut text = String::new();
    let mut words = Vec::new();
    let mut cursor = 0;
    for (i, _) in body.match_indices('(') {
        let Some((ms, len)) = marker(&body[i + 1..], b')') else {
            continue;
        };
        // In QRC a timing pair follows the syllable it belongs to.
        let syllable = &body[cursor..i];
        if !syllable.is_empty() {
            text.push_str(syllable);
            words.push((ms as f32 / 1000., syllable.to_owned()));
        }
        cursor = i + 1 + len;
    }
    let tail = &body[cursor..];
    text.push_str(tail);
    if let Some((_, last)) = words.last_mut() {
        last.push_str(tail);
    }
    (!text.trim().is_empty()).then_some(Line {
        time: start as f32 / 1000.,
        text,
        words,
    })
}

fn lines(content: &str) -> Vec<Line> {
    let mut result = Vec::new();
    for line in content.split(['\r', '\n']) {
        // Literal newlines in XML attributes may have been normalized to spaces.
        let mut headers = line
            .match_indices('[')
            .filter_map(|(i, _)| {
                let (start, len) = marker(&line[i + 1..], b']')?;
                Some((i, start, i + 1 + len))
            })
            .peekable();
        while let Some((_, start, begin)) = headers.next() {
            let end = headers.peek().map_or(line.len(), |h| h.0);
            if let Some(parsed) = row(start, &line[begin..end]) {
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
        ..Default::default()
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
