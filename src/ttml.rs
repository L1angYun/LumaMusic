use crate::library::Line;
use roxmltree::{Document, Node, ParsingOptions};

fn timestamp(s: &str) -> Option<f32> {
    let s = s.trim();
    let num = |v: &str| v.parse::<f64>().ok().filter(|x| x.is_finite() && *x >= 0.0);
    let t = if let Some(v) = s.strip_suffix("ms") {
        num(v)? / 1000.0
    } else if let Some(v) = s.strip_suffix('s') {
        num(v)?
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

fn auxiliary(n: Node<'_, '_>) -> bool {
    n.attributes().any(|a| {
        a.name() == "role"
            && a.value().split_ascii_whitespace().any(|role| {
                let role = role.to_ascii_lowercase();
                let role = role.strip_prefix("x-").unwrap_or(&role);
                role.starts_with("roman") || role.starts_with("translat") || role == "trans"
            })
    })
}

#[derive(Default)]
struct Row {
    text: String,
    marks: Vec<(usize, f32)>,
}

impl Row {
    fn collect(&mut self, n: Node<'_, '_>, depth: usize) {
        if depth >= 64 || auxiliary(n) {
            return;
        }
        if n.is_text() {
            let s = n.text().unwrap_or("");
            if s.contains(['\n', '\r']) && s.trim().is_empty() {
                return;
            }
            for ch in s.chars() {
                if ch.is_ascii_whitespace() {
                    if !self.text.is_empty() && !self.text.ends_with(' ') {
                        self.text.push(' ');
                    }
                } else {
                    self.text.push(ch);
                }
            }
            return;
        }
        if !n.is_element() {
            return;
        }
        let start = self.text.len();
        let count = self.marks.len();
        if n.tag_name().name() == "span" {
            if let Some(t) = n.attribute("begin").and_then(timestamp) {
                self.marks.push((start, t));
            }
        }
        for child in n.children() {
            self.collect(child, depth + 1);
        }
        if self.text[start..].trim().is_empty() {
            self.marks.truncate(count);
        }
    }

    fn finish(mut self, begin: Option<f32>) -> Option<Line> {
        self.text.truncate(self.text.trim_end().len());
        if self.text.is_empty() {
            return None;
        }
        let mut words = Vec::new();
        let mut end = self.text.len();
        for (start, t) in self.marks.into_iter().rev() {
            if start >= end {
                continue;
            }
            let word = self.text[start..end].trim_start_matches(' ');
            if !word.is_empty() {
                words.push((t, word.to_owned()));
                end -= word.len();
            }
        }
        let time = begin.or_else(|| words.last().map(|w| w.0))?;
        if end > 0 && !words.is_empty() {
            words.push((time, self.text[..end].to_owned()));
        }
        words.reverse();
        Some(Line {
            time,
            text: self.text,
            words,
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
        ..Default::default()
    };
    let Ok(doc) = Document::parse_with_options(s, opts) else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    for p in doc.descendants().filter(|n| n.tag_name().name() == "p") {
        if p.ancestors()
            .skip(1)
            .take(64)
            .enumerate()
            .any(|(i, n)| i == 63 || auxiliary(n) || matches!(n.tag_name().name(), "head" | "p"))
        {
            continue;
        }
        let mut row = Row::default();
        row.collect(p, 0);
        if let Some(line) = row.finish(p.attribute("begin").and_then(timestamp)) {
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
        assert_eq!(v[1].time, 3723.5);
        assert!(parse("<tt>").is_empty());
        assert!(parse("<p begin=\"NaNs\">咕</p>").is_empty());
    }
}
