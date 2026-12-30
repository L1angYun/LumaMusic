//! Optional, memory-only text for one QQ recording. No sidecar or cache writes.
use crate::library::{Line, parse_lrc, timestamp};
use qqmusic_api::models::lyric::{GetLyricResponse, decode_lyric_text};
use std::time::{Duration, Instant};

const UNAVAILABLE: &str = "暂无歌词";
const MAX_FIELD: usize = 256 * 1024;
const MAX_LINES: usize = 4096;

/// Run on the playback worker. Both formats share one deadline and the same
/// recording, account and plaintext setting. Keep SDK errors off the UI.
pub(crate) fn words(mid: &str, stop: &super::CancellationToken) -> Result<Vec<Line>, String> {
    if stop.is_cancelled() {
        return Err(UNAVAILABLE.into());
    }
    let expected = song_id(mid)?;
    let client = super::client().map_err(|_| UNAVAILABLE)?;
    let runtime = super::runtime().map_err(|_| UNAVAILABLE)?;
    let deadline = Instant::now() + Duration::from_secs(8);
    select(expected, |qrc| {
        let remaining = deadline.checked_duration_since(Instant::now())?;
        runtime.block_on(async {
            let request =
                client
                    .lyric
                    .get_lyric_with_crypt(mid, 1, qrc, true, true, false, Some(0));
            tokio::select! {
                biased;
                _ = stop.cancelled() => None,
                answer = tokio::time::timeout(remaining, request) => answer.ok()?.ok(),
            }
        })
    })
    .ok_or_else(|| UNAVAILABLE.to_owned())
}

// The SDK interprets an all-digit identifier as an integer song ID.
fn song_id(mid: &str) -> Result<Option<i64>, &'static str> {
    if !(1..=64).contains(&mid.len()) || !mid.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(UNAVAILABLE);
    }
    if mid.bytes().all(|b| b.is_ascii_digit()) {
        return mid
            .parse::<i64>()
            .ok()
            .filter(|n| *n > 0)
            .map(Some)
            .ok_or(UNAVAILABLE);
    }
    Ok(None)
}

fn select(
    expected: Option<i64>,
    mut request: impl FnMut(bool) -> Option<GetLyricResponse>,
) -> Option<Vec<Line>> {
    // A rejected request or a different recording isn't a format fallback.
    let rich = request(true)?;
    if !same_song(expected, &rich) {
        return None;
    }
    let primary = lines(&rich);
    // QQ can already supply ordinary timed LRC in the first reply.
    if primary.as_ref().is_some_and(|rows| rows[0].time >= 0.) {
        return primary;
    }
    let id = expected.or_else(|| (rich.songid > 0).then_some(rich.songid));
    let Some(ordinary) = request(false).filter(|r| same_song(id, r)) else {
        return primary;
    };
    let Some(mut fallback) = lines(&ordinary) else {
        return primary;
    };
    // Some formats only carry companion text in the first response.
    if rich.songid == ordinary.songid {
        supplement(&mut fallback, &rich);
    }
    Some(fallback)
}

fn same_song(expected: Option<i64>, reply: &GetLyricResponse) -> bool {
    reply.songid == 0 || (reply.songid > 0 && expected.is_none_or(|id| id == reply.songid))
}

fn lines(reply: &GetLyricResponse) -> Option<Vec<Line>> {
    let mut original = text_lines(&reply.lyric)?;
    supplement(&mut original, reply);
    Some(original)
}

fn supplement(original: &mut [Line], reply: &GetLyricResponse) {
    if let Some(translated) = text_lines(&reply.trans) {
        attach(original, &translated, |l| &mut l.translation);
    }
    if let Some(romanized) = text_lines(&reply.roma) {
        attach(original, &romanized, |l| &mut l.romanization);
    }
}

pub(crate) fn text_lines(value: &str) -> Option<Vec<Line>> {
    if value.len() > MAX_FIELD {
        return None;
    }
    // Only accept readable text from the SDK's public text fields.
    let text = decode_lyric_text(value)?;
    let text = text.trim_start_matches('\u{feff}').trim();
    if text.is_empty()
        || text.starts_with('{')
        || text
            .chars()
            .any(|c| c == '\u{fffd}' || (c.is_control() && !matches!(c, '\t' | '\n' | '\r')))
    {
        return None;
    }
    let result = if text.starts_with('<') {
        // Only route recognized documents. The shared TTML reader also
        // accepts paragraph fragments, which could include an HTML error.
        let options = roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 20_000,
        };
        let doc = roxmltree::Document::parse_with_options(text, options).ok()?;
        match doc.root_element().tag_name().name() {
            "tt" => crate::ttml::parse(text),
            "QrcInfos" | "LyricInfo" => crate::qrc::parse(text),
            _ => return None,
        }
    } else {
        bracketed_or_plain(text)?
    };
    (result.len() <= MAX_LINES && result.iter().any(|line| meaningful(&line.text)))
        .then_some(result)
}

fn bracketed_or_plain(text: &str) -> Option<Vec<Line>> {
    // Multiple leading time tags duplicate a line in the playback model.
    // Bound that expansion before passing the text to the common LRC parser.
    let mut rows = 0;
    let mut bytes = 0;
    for line in text
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let mut body = line;
        let mut copies = 0;
        while let Some((tag, rest)) = body.strip_prefix('[').and_then(|s| s.split_once(']')) {
            if timestamp(tag).is_some() {
                copies += 1;
            } else if copies == 0
                && tag.split_once(',').is_some_and(|(start, duration)| {
                    start.trim().parse::<u32>().is_ok() && duration.trim().parse::<u32>().is_ok()
                })
            {
                // QRC uses a row header and *postfix* word durations.
                // Preserve the source's boundaries, including pauses.
                return Some(crate::qrc::parse(text));
            } else if tag
                .trim_start()
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_digit)
            {
                // Never display malformed timing as prose.
                return None;
            } else if !tag.contains(':') {
                break;
            }
            body = rest.trim_start();
        }
        if let Some(markup) = body.strip_prefix('<')
            && (copies == 0
                || markup
                    .split_once('>')
                    .and_then(|(s, _)| timestamp(s))
                    .is_none())
        {
            return None;
        }
        rows += copies.max(1);
        bytes += copies.max(1) * line.len();
        if line.len() > 8192 || rows > MAX_LINES || bytes > 2 * MAX_FIELD {
            return None;
        }
    }
    Some(parse_lrc(text))
}

fn meaningful(text: &str) -> bool {
    let text = text.trim();
    text.chars().any(char::is_alphanumeric)
        && !(text.len() >= 32 && text.bytes().all(|b| b.is_ascii_hexdigit()))
        && !matches!(
            text.trim_end_matches(['。', '！', '!']),
            "暂无歌词"
                | "暂无翻译"
                | "暂不提供歌词"
                | "纯音乐，请欣赏"
                | "纯音乐，请您欣赏"
                | "此歌曲为没有填词的纯音乐，请您欣赏"
                | "null"
                | "undefined"
        )
}

// A centisecond LRC clock can truncate a millisecond QRC clock. Prefer exact
// timestamps and allow rounding only if there is a single nearby candidate.
fn aligned(rows: &[Line], time: f32) -> Option<usize> {
    let next = rows.partition_point(|row| row.time < time);
    if rows.get(next).is_some_and(|row| row.time == time) {
        return Some(next);
    }
    let first = rows.partition_point(|row| row.time <= time - 0.01);
    let after = rows.partition_point(|row| row.time < time + 0.01);
    (after == first + 1).then_some(first)
}

pub(crate) fn join_notes(original: &mut [Line], notes: &[Line], romanized: bool) {
    if original.is_empty() || notes.is_empty() {
        return;
    }
    if romanized {
        attach(original, notes, |line| &mut line.romanization)
    } else {
        attach(original, notes, |line| &mut line.translation)
    }
}
fn attach(original: &mut [Line], notes: &[Line], field: fn(&mut Line) -> &mut String) {
    let plain = original[0].time < 0.;
    // Only two complete untimed texts can be paired by position.
    if plain != (notes[0].time < 0.) || (plain && original.len() != notes.len()) {
        return;
    }
    for (i, note) in notes.iter().enumerate() {
        let index = if plain {
            i
        } else {
            let Some(index) = aligned(original, note.time) else {
                continue;
            };
            if aligned(notes, original[index].time) != Some(i) {
                continue;
            }
            index
        };
        let line = &mut original[index];
        let text = note.text.trim();
        if meaningful(text)
            && !line.text.split(" / ").any(|part| part.trim() == text)
            && line.translation.trim() != text
            && line.romanization.trim() != text
            && field(line).is_empty()
        {
            text.clone_into(field(line));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(original: &str, translation: &str) -> GetLyricResponse {
        GetLyricResponse {
            songid: 37,
            lyric: original.to_owned(),
            trans: translation.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn cancelled_lyric_query_exits_before_starting_a_client() {
        let stop = super::super::CancellationToken::new();
        stop.cancel();
        assert!(words("synthetic", &stop).is_err());
    }
    #[test]
    fn validates_identifiers_before_creating_a_client_and_checks_known_response_ids() {
        for invalid in [
            "",
            " ",
            "0",
            "999999999999999999999999",
            "x?y",
            "../x",
            "甲",
            &"a".repeat(65),
        ] {
            assert!(song_id(invalid).is_err());
        }
        assert_eq!(song_id("aB3"), Ok(None));
        assert_eq!(song_id("037"), Ok(Some(37)));
        for expected in [36, 37] {
            let parsed = select(Some(expected), |qrc| {
                assert!(qrc);
                Some(fixture("[00:01]样本", ""))
            });
            assert_eq!(parsed.is_some(), expected == 37);
        }
    }

    #[test]
    fn qrc_preserves_real_durations_gaps_and_both_companions_in_one_request() {
        let parsed = select(None, |qrc| {
            assert!(qrc);
            let mut reply = fixture(
                "[ti:测试]\n[offset:100]\n[1108,920]甲(1150,200)乙(1700,300)\n[3100,500]丙(3100,500)",
                "[00:01.00]AB\n[00:03]C",
            );
            reply.roma = "[1008,920]jia(1050,200) yi(1600,300)".into();
            Some(reply)
        }).unwrap();
        assert_eq!(parsed.len(), 2);
        let line = &parsed[0];
        assert_eq!((line.time, line.end), (1.008, Some(1.928)));
        assert_eq!(line.text, "甲乙");
        assert_eq!(line.words, [(1.05, "甲".into()), (1.6, "乙".into())]);
        assert_eq!(line.word_ends, [Some(1.25), Some(1.9)]);
        assert_eq!(line.translation, "AB");
        assert_eq!(line.romanization, "jia yi");
        assert_eq!(parsed[1].translation, "C");
        assert!(parsed[1].romanization.is_empty());
    }

    #[test]
    fn readable_qrc_xml_and_ttml_preserve_word_boundaries_and_inline_notes() {
        let qrc = r#"<?xml version="1.0"?><QrcInfos><LyricInfo>
            <Lyric_1 LyricContent="[1000,800]甲(1000,200)乙(1500,300)" />
            </LyricInfo></QrcInfos>"#;
        let ttml = r#"<tt xmlns:m="urn:test"><body><p begin="1" end="1.8">
            <span begin="1" end="1.2">甲</span><span begin="1.5" end="1.8">乙</span>
            <span m:role="x-translation">AB</span><span m:role="x-roman">jia yi</span>
            </p></body></tt>"#;
        for original in [qrc, ttml] {
            let mut reply = fixture(original, "[00:01]外部注释");
            reply.roma = "[00:01]拼音".into();
            let rows = lines(&reply).unwrap();
            let line = &rows[0];
            assert_eq!(line.words, [(1., "甲".into()), (1.5, "乙".into())]);
            assert_eq!(line.word_ends, [Some(1.2), Some(1.8)]);
            if original == ttml {
                assert_eq!(line.translation, "AB");
                assert_eq!(line.romanization, "jia yi");
            } else {
                assert_eq!(line.translation, "外部注释");
                assert_eq!(line.romanization, "拼音");
            }
        }
    }

    #[test]
    fn unreadable_or_untimed_input_falls_back_to_same_recording_without_fake_words() {
        for first in ["", "甲\0乙", &"A5".repeat(90), "文字样本", "<tt/>"] {
            let mut requests = Vec::new();
            let parsed = select(None, |qrc| {
                requests.push(qrc);
                if qrc {
                    Some(fixture(first, "[00:01]A"))
                } else {
                    let mut reply = fixture("[00:01]甲", "");
                    reply.roma = "[00:01]jia".into();
                    Some(reply)
                }
            })
            .unwrap();
            assert_eq!(requests, [true, false]);
            assert_eq!(parsed[0].time, 1.);
            assert!(parsed[0].words.is_empty() && parsed[0].word_ends.is_empty());
            assert_eq!(parsed[0].translation, "A");
            assert_eq!(parsed[0].romanization, "jia");
        }
    }

    #[test]
    fn playback_does_not_retry_denial_or_mix_recordings() {
        assert!(
            select(None, |qrc| {
                assert!(qrc);
                None
            })
            .is_none()
        );
        let parsed = select(None, |qrc| {
            let mut reply = fixture("", "[00:01]A");
            if !qrc {
                reply.songid = 38;
                reply.lyric = "[00:01]乙".into();
            }
            Some(reply)
        });
        assert!(parsed.is_none());
    }

    #[test]
    fn failed_ordinary_lookup_keeps_readable_plain_text_and_its_notes_untimed() {
        let rows = select(None, |qrc| {
            qrc.then(|| {
                let mut reply = fixture("甲\n乙", "A\nB");
                reply.roma = "jia\nyi".into();
                reply
            })
        })
        .unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.time < 0.
            && row.words.is_empty()
            && row.word_ends.is_empty()
            && row.end.is_none()));
        assert_eq!(rows[1].translation, "B");
        assert_eq!(rows[1].romanization, "yi");
    }

    #[test]
    fn row_only_results_never_synthesize_word_markers_or_make_a_redundant_request() {
        for source in ["[00:01]测试项目", "[1000,1500]测试项目"] {
            let parsed = select(None, |qrc| {
                assert!(qrc);
                Some(fixture(source, ""))
            })
            .unwrap();
            assert_eq!(parsed[0].text, "测试项目");
            assert!(parsed[0].words.is_empty());
            assert!(parsed[0].word_ends.is_empty());
        }
    }

    #[test]
    fn ambiguous_companion_clock_does_not_guess_between_adjacent_rows() {
        let parsed = lines(&fixture(
            "[00:01.001]甲\n[00:01.008]乙\n[00:02]丙",
            "[00:01.00]A\n[00:02]C",
        ))
        .unwrap();
        assert!(parsed[0].translation.is_empty() && parsed[1].translation.is_empty());
        assert_eq!(parsed[2].translation, "C");
    }

    #[test]
    fn translation_uses_adjusted_times_not_positions_and_keeps_word_timings() {
        let reply = fixture(
            "\u{feff}[ti:青瓦]\n[offset:100]\n[00:01.1]<00:01.1>小风<00:01.5>铃\n[00:02.1]敲了三声\n[00:03.1]暮色回信",
            "[00:00.5]未配对\n[00:01]Tiny bell\n[00:02.5]省略\n[00:03]Dusk replies",
        );
        let parsed = lines(&reply).unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].text, "小风铃");
        assert_eq!(parsed[0].words, [(1., "小风".into()), (1.4, "铃".into())]);
        assert_eq!(parsed[0].translation, "Tiny bell");
        assert!(parsed[1].translation.is_empty());
        assert_eq!(parsed[2].translation, "Dusk replies");
    }

    #[test]
    fn plain_pairs_require_equal_length_and_ignore_duplicate_translations() {
        let orig = "石阶数到七\n灯下有封信";
        let paired = lines(&fixture(orig, "石阶数到七\nA letter by the lamp")).unwrap();
        assert_eq!(paired[0].time, -1.);
        assert!(paired[0].translation.is_empty());
        assert_eq!(paired[1].translation, "A letter by the lamp");
        for trans in ["A single note", "[00:03]One\n[00:05]Two", "//\n暂无翻译"] {
            let parsed = lines(&fixture(orig, trans)).unwrap();
            assert!(parsed.iter().all(|l| l.translation.is_empty()));
        }
    }

    #[test]
    fn repeated_time_tags_expand_before_merging_and_do_not_duplicate_inline_notes() {
        let reply = fixture(
            "[00:01][00:05]街灯\n[00:03]新月\n[00:03]New moon",
            "[00:01][00:05]Street lights\n[00:03]New moon",
        );
        let parsed = lines(&reply).unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].translation, "Street lights");
        assert_eq!(parsed[1].text, "新月 / New moon");
        assert!(parsed[1].translation.is_empty());
        assert_eq!(parsed[2].translation, "Street lights");
    }

    #[test]
    fn unavailable_or_nontext_fields_never_replace_the_original() {
        for invalid in [
            "",
            "[ar:示例]",
            "暂无歌词",
            "[00:00]纯音乐，请欣赏。",
            "甲\0乙",
            "[00:88]无效",
            "<html>request unavailable</html>",
            r#"<html><p begin="2">无效</p></html>"#,
            "[0,错误]无效",
            "[00:01]<html>无效",
            &"a".repeat(1024),
            &"字".repeat(8193),
            &"甲\n".repeat(MAX_LINES + 1),
            &"甲".repeat(MAX_FIELD),
        ] {
            assert!(lines(&fixture(invalid, "译文")).is_none());
            let parsed = lines(&fixture("[00:01]纸飞机", invalid)).unwrap();
            assert_eq!(parsed[0].text, "纸飞机");
            assert!(parsed[0].translation.is_empty());
        }
        let repeated = format!("{}余音\n", "[00:01]".repeat(30)).repeat(300);
        assert!(text_lines(&repeated).is_none());
    }
}
