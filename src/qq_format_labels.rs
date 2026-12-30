//! Additional formats in the catalog describe recordings, never the user's
//! entitlement or the format of a playing stream.
use egui::Context;
use std::sync::mpsc::{self, Receiver, TryRecvError};

#[derive(Default)]
pub(super) struct Catalog {
    mid: String,
    pending: Option<Receiver<Option<Vec<u16>>>>,
    labels: Option<Labels>,
    failed: bool,
}
#[derive(Default)]
struct Labels {
    sq: bool,
    extra: Vec<&'static str>,
}
impl Labels {
    fn new(codes: &[u16]) -> Self {
        let mut labels = Self {
            sq: codes.contains(&700),
            ..Default::default()
        };
        for (name, group) in [
            ("臻品母带", &[5500u16][..]),
            ("Hi-Res", &[2400]),
            ("杜比全景声", &[4000, 4100, 4200, 4300]),
            ("臻品全景声", &[5200, 5300]),
            ("银河 5.1", &[5000]),
            ("银河", &[4500]),
            ("黑胶", &[2500]),
            ("Ogg 1000k", &[1000]),
            ("Ogg 640k", &[640]),
        ] {
            if group.iter().any(|code| codes.contains(code)) {
                labels.extra.push(name);
            }
        }
        labels
    }
}
impl Catalog {
    pub(super) fn update(&mut self, ctx: &Context, mid: &str) {
        if self.mid != mid {
            *self = Self {
                mid: mid.to_owned(),
                ..Default::default()
            };
        }
        if self.labels.is_some() || self.failed || mid.is_empty() {
            return;
        }
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(Some(codes)) if !codes.is_empty() => self.labels = Some(Labels::new(&codes)),
                Err(TryRecvError::Empty) => return,
                _ => self.failed = true,
            }
            self.pending = None;
            return;
        }
        if !crate::qq_catalog_port::enabled() {
            return;
        }
        let target = mid.to_owned();
        let wake = ctx.clone();
        let (tx, rx) = mpsc::channel();
        if std::thread::Builder::new()
            .name("QQ quality labels".into())
            .spawn(move || {
                if tx.send(crate::qq_catalog_port::editions(&target)).is_ok() {
                    wake.request_repaint();
                }
            })
            .is_ok()
        {
            self.pending = Some(rx);
        } else {
            self.failed = true;
        }
    }
    pub(super) fn retry_on_open(&mut self) {
        self.failed = false;
    }
    pub(super) fn sq_listed(&self) -> bool {
        self.labels.as_ref().is_some_and(|labels| labels.sq)
    }
    pub(super) fn context(&self) -> Option<String> {
        // Keep the centered modal anchored while lookup results arrive.
        if self.pending.is_some() {
            return Some("正在核对曲库中的其他音质…".into());
        }
        if self.failed {
            return Some("未能核对其他音质，重新打开可重试".into());
        }
        let extra = &self.labels.as_ref()?.extra;
        if extra.is_empty() {
            return Some("曲库未列出其他音质".into());
        }
        let names = extra.join("、");
        Some(format!("暂不支持的音质  ·  {names}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_formats_deduplicate_related_labels_and_cannot_set_playback_state() {
        let info = Labels::new(&[128, 320, 5500, 700, 4000, 4300, 2400, 5500, 1234]);
        assert_eq!(info.extra, ["臻品母带", "Hi-Res", "杜比全景声"]);
        assert!(info.sq);
        let mut c = Catalog {
            mid: "A".to_owned(),
            ..Default::default()
        };
        let (tx, rx) = mpsc::channel();
        c.pending = Some(rx);
        assert!(c.context().is_some());
        tx.send(Some(vec![320, 700])).unwrap();
        c.update(&Context::default(), "A");
        assert!(c.sq_listed() && c.context().is_some() && !c.failed);
        c.update(&Context::default(), "");
        assert!(!c.sq_listed() && c.context().is_none());
    }
    #[test]
    fn failed_or_empty_lookup_keeps_the_quality_modal_still_and_can_retry() {
        for result in [None, Some(Vec::new())] {
            let (tx, rx) = mpsc::channel();
            let mut c = Catalog {
                mid: "A".to_owned(),
                pending: Some(rx),
                ..Default::default()
            };
            tx.send(result).unwrap();
            c.update(&Context::default(), "A");
            assert!(c.failed && !c.sq_listed() && c.context().is_some());
            c.retry_on_open();
            assert!(!c.failed);
        }
    }
    #[test]
    fn retired_catalog_lookup_cannot_put_a_badge_on_the_next_recording() {
        let (tx, rx) = mpsc::channel();
        let mut c = Catalog {
            mid: "A".into(),
            pending: Some(rx),
            ..Default::default()
        };
        c.update(&Context::default(), "");
        assert!(tx.send(Some(vec![700, 5500])).is_err());
        assert!(!c.sq_listed() && c.context().is_none());
    }
}
