//! Timed lyrics, independent of file I/O, UI and audio backends.

use encoding_rs::{Encoding, GB18030, UTF_8, UTF_16BE, UTF_16LE};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Line {
    /// Absolute seconds, or -1 for plain text without timestamps.
    pub time: f32,
    pub text: String,
    /// Absolute syllable start times and their text, including internal spaces.
    pub words: Vec<(f32, String)>,
    /// Absolute end in seconds, only when specified in the source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<f32>,
    /// Indexed like `words`. Empty for formats with no syllable ends.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub word_ends: Vec<Option<f32>>,
    /// Optional TTML companion lines. They never contribute to the sung text.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub translation: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub romanization: String,
}

pub const MAX_LYRICS: usize = 2 * 1024 * 1024;

/// Decode a sidecar without changing line endings, spaces or markup. Both
/// the input and the resulting UTF-8 must fit the editor's file limit.
pub fn decode(bytes: &[u8], ext: &str) -> Result<String, String> {
    let qrc = ext.eq_ignore_ascii_case("qrc");
    if !qrc && !ext.eq_ignore_ascii_case("lrc") && !ext.eq_ignore_ascii_case("ttml") {
        return Err("仅支持 LRC、TTML 和明文 QRC".into());
    }
    if bytes.len() > MAX_LYRICS {
        return Err("歌词不能超过 2 MB".into());
    }
    let (encoding, skip) = Encoding::for_bom(bytes).unwrap_or_else(|| {
        // Check the UTF-16 signatures before UTF-8. ASCII and interleaved
        // zeroes would otherwise look like valid UTF-8.
        let encoding = match bytes {
            [b'[' | b'<', 0, ..] => UTF_16LE,
            [0, b'[' | b'<', ..] => UTF_16BE,
            _ if std::str::from_utf8(bytes).is_ok() => UTF_8,
            _ => GB18030,
        };
        (encoding, 0)
    });
    if qrc && encoding.name() != UTF_8.name() {
        return Err("仅支持 UTF-8 明文 QRC".into());
    }
    let text = encoding
        .decode_without_bom_handling_and_without_replacement(&bytes[skip..])
        .ok_or("歌词文件编码无效")?;
    if text.len() > MAX_LYRICS {
        return Err("歌词不能超过 2 MB".into());
    }
    if text.trim().is_empty()
        || text
            .chars()
            .any(|c| c == '\u{fffd}' || (c.is_control() && !matches!(c, '\r' | '\n' | '\t')))
    {
        return Err("请使用可读的歌词文本，文件为空或含有无效字符".into());
    }
    Ok(text.into_owned())
}

/// Parse a sidecar using its case-insensitive extension without a leading dot.
pub fn parse_bytes(bytes: &[u8], ext: &str) -> Result<Vec<Line>, String> {
    let text = decode(bytes, ext)?;
    let lines = if ext.eq_ignore_ascii_case("ttml") {
        crate::ttml::parse(&text)
    } else if ext.eq_ignore_ascii_case("qrc") {
        crate::qrc::parse(&text)
    } else {
        parse_lrc(&text)
    };
    if lines.is_empty() {
        return Err("没有识别到有效歌词".into());
    }
    Ok(lines)
}

// Parse decimal fractions as milliseconds before converting to the player's clock.
pub fn timestamp(token: &str) -> Option<i64> {
    fn number(value: &str) -> Option<i64> {
        if value.len() > 6 || !value.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        value.parse().ok()
    }
    let (a, rest) = token.trim().split_once(':')?;
    let mut minutes = number(a)?;
    let (seconds, fraction) = match rest.split_once(['.', ',']) {
        Some((clock, frac)) => {
            if let Some((mm, ss)) = clock.split_once(':') {
                minutes = minutes * 60 + number(mm)?;
                (ss, frac)
            } else {
                (clock, frac)
            }
        }
        // Some legacy players use [mm:ss:xx] instead of a decimal point.
        None => rest.split_once(':').unwrap_or((rest, "")),
    };
    let seconds = number(seconds)?;
    if seconds >= 60 {
        return None;
    }
    let millis = if fraction.is_empty() {
        0
    } else {
        if !fraction.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let digits = fraction.get(..fraction.len().min(3))?;
        number(digits)? * 10_i64.pow(3 - digits.len() as u32)
    };
    Some((minutes * 60 + seconds) * 1000 + millis)
}

fn split_words(body: &str, start: i64) -> (String, Vec<(i64, String)>) {
    let mut words = Vec::new();
    let mut cursor = 0;
    let mut time = start;
    for (index, _) in body.match_indices('<') {
        let tail = &body[index + 1..];
        let Some(end) = tail.bytes().take(24).position(|b| b == b'>') else {
            continue;
        };
        let token = &tail[..end];
        let Some(next) = timestamp(token) else {
            continue;
        };
        if index > cursor {
            words.push((time, body[cursor..index].to_owned()));
        }
        time = next;
        cursor = index + token.len() + 2;
    }
    if cursor == 0 {
        return (body.to_owned(), words);
    }
    if cursor < body.len() {
        words.push((time, body[cursor..].to_owned()));
    }
    (words.iter().map(|(_, word)| word.as_str()).collect(), words)
}

pub fn parse_lrc(source: &str) -> Vec<Line> {
    let source = source.trim_matches(['\u{feff}', '\0']);
    let lines = || {
        source
            .split(['\r', '\n'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    // A positive LRC offset advances the display, even when the tag is at the end.
    let offset = lines()
        .find_map(|line| {
            let (key, value) = line.strip_prefix('[')?.strip_suffix(']')?.split_once(':')?;
            if !key.trim().eq_ignore_ascii_case("offset") {
                return None;
            }
            value.trim().parse::<i32>().ok()
        })
        .unwrap_or(0) as i64;
    let adjusted = |ms: i64| (ms - offset).max(0);
    let seconds = |ms: i64| (ms as f64 / 1000.0) as f32;
    // Adjacent milliseconds can round to the same f32 after 16,384 seconds.
    // Sort and combine translations by the exact adjusted timestamp instead.
    let mut timed = BTreeMap::new();
    let mut plain = Vec::new();
    for mut body in lines() {
        let mut times = Vec::new();
        while let Some((token, rest)) = body.strip_prefix('[').and_then(|s| s.split_once(']')) {
            if let Some(ms) = timestamp(token) {
                if times.len() < 32 {
                    times.push(ms);
                }
            } else if !times.is_empty() || !token.contains(':') {
                break;
            }
            body = rest.trim_start();
        }
        if body.is_empty() {
            continue;
        }
        let Some(&first) = times.iter().min() else {
            plain.push(Line {
                time: -1.0,
                text: body.into(),
                ..Default::default()
            });
            continue;
        };
        let (text, words) = split_words(body, first);
        if text.trim().is_empty() {
            continue;
        }
        for start in times {
            let key = adjusted(start);
            // Keep the original separate until all copies have been seen.
            // A translation may precede a matching enhanced copy of the lyric.
            let (original_start, line, notes) = timed.entry(key).or_insert_with(|| {
                let line = Line {
                    time: seconds(key),
                    text: text.clone(),
                    ..Default::default()
                };
                (start, line, Vec::new())
            });
            if line.text != text {
                notes.push(text.clone());
            } else if start == *original_start && line.words.is_empty() && !words.is_empty() {
                line.words = words
                    .iter()
                    .map(|(ms, word)| (seconds(adjusted(ms + start - first)), word.clone()))
                    .collect();
            }
        }
    }
    if timed.is_empty() {
        return plain;
    }
    timed
        .into_values()
        .map(|(_, mut line, notes)| {
            let mut seen = BTreeSet::new();
            for text in &notes {
                if notes.len() > 1 && !seen.insert(text) {
                    continue;
                }
                line.text.push_str(" / ");
                line.text.push_str(text);
                if let Some((time, _)) = line.words.last() {
                    line.words.push((*time, format!(" / {text}")));
                }
            }
            line
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16(text: &str, little_endian: bool, bom: bool) -> Vec<u8> {
        let prefix = if bom { "\u{feff}" } else { "" };
        prefix
            .encode_utf16()
            .chain(text.encode_utf16())
            .flat_map(|c| {
                if little_endian {
                    c.to_le_bytes()
                } else {
                    c.to_be_bytes()
                }
            })
            .collect()
    }

    #[test]
    fn long_recordings_only_merge_identical_milliseconds() {
        let lines = parse_lrc(
            "[273:04.102]乙\n[273:04.101]<273:04.101>甲\n[04:33:04.101]丙\n[offset:+100]",
        );
        assert_eq!(lines.len(), 2);
        // Both reduce to the same public playback clock value.
        assert_eq!(lines[0].time, lines[1].time);
        assert_eq!(lines[0].text, "甲 / 丙");
        assert_eq!(
            lines[0].words,
            [
                (lines[0].time, "甲".into()),
                (lines[0].time, " / 丙".into())
            ]
        );
        assert_eq!(lines[1].text, "乙");
        // Avoid rounding the millisecond count before dividing by 1000.
        let lines = parse_lrc("[279:37.219]<279:37.219>丁");
        assert_eq!(lines[0].time, 16_777.219_f64 as f32);
        assert_eq!(lines[0].words[0].0, lines[0].time);
    }

    #[test]
    fn repeated_timestamps_preserve_syllables_offsets_and_plain_text() {
        let lines = parse_lrc(
            "[00:06][00:01.10]<00:01.10>甲<00:01.75>乙<00:02.10>\n\
             [00:03:20]丙\n[00:03.2]丁\n[offset:+100]",
        );
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].words, [(1., "甲".into()), (1.65, "乙".into())]);
        assert_eq!(lines[1].text, "丙 / 丁");
        assert_eq!(lines[2].words, [(5.9, "甲".into()), (6.55, "乙".into())]);
        let plain = parse_bytes("甲\n乙".as_bytes(), "lrc").unwrap();
        assert_eq!(plain[1].time, -1.);
        assert_eq!(plain[1].text, "乙");
    }

    #[test]
    fn enhanced_copy_fills_missing_timing_across_interleaved_translations() {
        let lines = parse_lrc(
            "[00:01][00:06]甲乙\n[00:01]A B\n[00:01]<00:01>A <00:01.20>B\n\
             [00:06][00:01]<00:01>甲<00:01.50>乙\n[00:01]jia yi\n\
             [00:01]<00:01>甲<00:01.90>乙\n[00:01]甲乙\n[offset:+100]",
        );
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "甲乙 / A B / jia yi");
        assert_eq!(
            lines[0].words,
            [
                (0.9, "甲".into()),
                (1.4, "乙".into()),
                (1.4, " / A B".into()),
                (1.4, " / jia yi".into()),
            ]
        );
        assert_eq!(lines[1].text, "甲乙");
        assert_eq!(lines[1].words, [(5.9, "甲".into()), (6.4, "乙".into())]);
    }

    #[test]
    fn companion_or_clamped_timestamp_cannot_supply_original_timing() {
        let lines = parse_lrc(
            "[00:00.10]甲乙\n[00:00.20]<00:00.20>甲<00:00.70>乙\n\
             [00:02]甲乙\n[00:02]<00:02>jia <00:02.50>yi\n[offset:+300]",
        );
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "甲乙");
        assert_eq!(lines[1].text, "甲乙 / jia yi");
        assert!(lines.iter().all(|line| line.words.is_empty()));
    }

    #[test]
    fn strict_decoding_preserves_source_text_and_recognizes_bomless_utf16() {
        for (ext, sample) in [
            ("LrC", "[00:01.25]甲\r\n\t"),
            ("TTML", r#"<tt><body><p begin="1.25">甲</p></body></tt>"#),
        ] {
            let mut inputs = vec![
                sample.as_bytes().to_vec(),
                format!("\u{feff}{sample}").into_bytes(),
                GB18030.encode(sample).0.into_owned(),
            ];
            for le in [true, false] {
                for bom in [true, false] {
                    inputs.push(utf16(sample, le, bom));
                }
            }
            for bytes in inputs {
                assert_eq!(decode(&bytes, ext).unwrap(), sample);
                let lines = parse_bytes(&bytes, ext).unwrap();
                assert_eq!(lines.len(), 1);
                assert_eq!((lines[0].time, lines[0].text.as_str()), (1.25, "甲"));
            }
        }
    }

    #[test]
    fn plaintext_qrc_accepts_only_utf8() {
        let sample = "[1250,500]甲(1250,500)";
        for text in [sample.to_owned(), format!("\u{feff}{sample}")] {
            let lines = parse_bytes(text.as_bytes(), "QRC").unwrap();
            assert_eq!(lines[0].text, "甲");
            assert_eq!(lines[0].end, Some(1.75));
            assert_eq!(lines[0].word_ends, [Some(1.75)]);
        }
        assert!(decode(&utf16(sample, true, true), "qrc").is_err());
        assert!(decode(&utf16(sample, false, false), "QRC").is_err());
        assert!(decode(&GB18030.encode(sample).0, "qrc").is_err());
    }

    #[test]
    fn invalid_text_and_unparseable_files_return_errors() {
        for ext in ["lrc", "ttml", "qrc"] {
            for bytes in [
                b" \t\r\n".as_slice(),
                b"[00:01]a\0b",
                b"\xef\xbb\xbf\xff",
                b"\xff\xfe\xd8",
                b"\xfe\xff\xd8\x00",
                "a\u{fffd}b".as_bytes(),
            ] {
                assert!(decode(bytes, ext).is_err());
            }
        }
        assert!(parse_bytes(b"[00:01]a", "txt").is_err());
        assert!(parse_bytes(b"[ar:artist]", "lrc").is_err());
        assert!(parse_bytes(b"<tt>", "ttml").is_err());
        assert!(parse_bytes(b"[0,x]abc", "qrc").is_err());
    }

    #[test]
    fn file_and_decoded_text_share_the_same_size_limit() {
        assert!(decode(&vec![b'a'; MAX_LYRICS], "lrc").is_ok());
        assert!(decode(&vec![b'a'; MAX_LYRICS + 1], "lrc").is_err());
        let expanded = utf16(&"甲".repeat(MAX_LYRICS / 3 + 1), true, true);
        assert!(expanded.len() < MAX_LYRICS);
        assert!(decode(&expanded, "lrc").is_err());
    }

    #[test]
    fn old_serialized_lines_round_trip_without_new_fields() {
        let json = serde_json::json!({"time":1.0, "text":"甲", "words":[[1.0,"甲"]]});
        let line: Line = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(line.end, None);
        assert!(line.word_ends.is_empty());
        assert!(line.translation.is_empty() && line.romanization.is_empty());
        assert_eq!(serde_json::to_value(line).unwrap(), json);
    }
}
