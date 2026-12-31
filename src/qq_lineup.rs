//! Slots in the unfiltered song storage stay stable as the playback order changes.
use crate::{design::*, library::QqSong, order};
use egui::*;
use std::collections::{HashMap, VecDeque};

const MAX_SONGS: usize = 20_000;
const MAX_HISTORY: usize = 512;

fn valid_mid(mid: &str) -> bool {
    (1..=64).contains(&mid.len()) && mid.bytes().all(|b| b.is_ascii_alphanumeric())
}

struct Request {
    slot: usize,
    replay: bool,
}

#[derive(Default)]
pub(crate) struct Lineup {
    songs: Vec<QqSong>,
    slots: Vec<usize>,
    // Equal MIDs share a shuffle identity, including nonadjacent duplicates.
    ids: Vec<usize>,
    shuffle: order::Shuffle,
    // The shared shuffle groups by MID. Preserve exact occurrences across
    // insertions, including consecutive manual requests for the same MID.
    history: VecDeque<usize>,
    requested: Vec<Request>,
    mode: Option<u8>,
    reveal: bool,
}

impl Lineup {
    pub(crate) fn replace(&mut self, songs: Vec<QqSong>, slot: usize) -> bool {
        let mut slots = Vec::with_capacity(songs.len());
        let mut ids = Vec::with_capacity(songs.len());
        let mut first = HashMap::new();
        for (i, song) in songs.iter().enumerate() {
            let mid = song.mid.as_str();
            if valid_mid(mid) {
                slots.push(i);
                ids.push(*first.entry(mid).or_insert(i));
            }
        }
        let Ok(index) = slots.binary_search(&slot) else {
            return false;
        };
        *self = Self {
            songs,
            slots,
            ids,
            reveal: true,
            ..Self::default()
        };
        self.shuffle.slot = Some(index);
        true
    }

    pub(crate) fn enqueue(&mut self, song: QqSong, next: bool, mode: u8) -> bool {
        let Some(index) = self.shuffle.slot.filter(|&i| i < self.slots.len()) else {
            return false;
        };
        let slot = self.songs.len();
        if slot >= MAX_SONGS || !valid_mid(&song.mid) {
            return false;
        }
        self.set_mode(mode);
        let id = self
            .ids
            .iter()
            .copied()
            .find(|&id| self.songs[id].mid == song.mid)
            .unwrap_or(slot);
        let at = if next { index + 1 } else { self.slots.len() };
        self.songs.push(song);
        self.slots.insert(at, slot);
        self.ids.insert(at, id);
        if next {
            self.requested.push(Request {
                slot,
                replay: false,
            });
        }
        true
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub(crate) fn slot(&self) -> Option<usize> {
        self.slots.get(self.shuffle.slot?).copied()
    }

    pub(crate) fn current(&self) -> Option<&QqSong> {
        self.songs.get(self.slot()?)
    }

    /// Fill in a shared link or a sparse row without changing another
    /// occurrence, its order, or the shuffle identity.
    pub(crate) fn update_current(&mut self, details: QqSong) -> Option<QqSong> {
        let slot = self.slot()?;
        let row = self.songs.get_mut(slot)?;
        if row.mid != details.mid {
            return None;
        }
        if !details.title.trim().is_empty() {
            row.title = details.title;
        }
        if !details.artist.trim().is_empty() {
            row.artist = details.artist;
        }
        if !details.album.trim().is_empty() {
            row.album = details.album;
        }
        if details.duration.is_finite()
            && (0.0..=86_400.).contains(&details.duration)
            && details.duration > 0.
        {
            row.duration = details.duration;
        }
        Some(row.clone())
    }

    pub(crate) fn select(&mut self, slot: usize) -> bool {
        let Some(index) = self.slots.iter().position(|&s| s == slot) else {
            return false;
        };
        self.requested.retain(|r| !r.replay && r.slot != slot);
        if self.mode == Some(2) && self.shuffle.slot != Some(index) {
            self.requested.push(Request {
                slot,
                replay: false,
            });
            return self.step(false, false, 2);
        }
        self.shuffle.slot = Some(index);
        self.reveal = true;
        true
    }

    fn set_mode(&mut self, mode: u8) {
        if self.mode != Some(mode) {
            let slot = self.shuffle.slot;
            self.shuffle.clear();
            self.shuffle.slot = slot;
            self.history.clear();
            self.requested.retain(|r| !r.replay);
            self.mode = Some(mode);
        }
    }

    pub(crate) fn step(&mut self, previous: bool, natural: bool, mode: u8) -> bool {
        let Some(index) = self.shuffle.slot else {
            return false;
        };
        self.set_mode(mode);
        let current = self.slots[index];
        let target = if !previous {
            self.requested.pop().map(|r| r.slot)
        } else if mode == 2 {
            let Some(slot) = self.history.pop_back() else {
                return true;
            };
            self.requested.push(Request {
                slot: current,
                replay: true,
            });
            Some(slot)
        } else {
            None
        };
        let target = target.and_then(|slot| self.slots.iter().position(|&s| s == slot));
        // Let the shared order advance the shuffle round once per distinct
        // recording. A requested twin only advances the occurrence cursor.
        let twin = target.is_some_and(|i| self.ids[i] == self.ids[index]);
        if !previous
            && let Some(i) = target
            && !twin
        {
            self.shuffle.enqueue(self.ids[i]);
        }
        let advanced = twin
            || order::step(
                &self.ids,
                self.ids[index],
                previous,
                mode,
                natural,
                &mut self.shuffle,
            )
            .is_some();
        if let Some(i) = target {
            self.shuffle.slot = Some(i);
        }
        if mode == 2 && !previous && self.shuffle.slot != Some(index) {
            if self.history.len() == MAX_HISTORY {
                self.history.pop_front();
            }
            self.history.push_back(current);
        }
        self.reveal |= self.shuffle.slot != Some(index);
        advanced
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, r: Rect, playing: bool) -> Option<usize> {
        const HEIGHT: f32 = 52.;
        const GAP: f32 = 2.;
        const SCROLL: &str = "qq-lineup-rows";

        if !r.is_positive() {
            return None;
        }
        // The host owns the close button at the right edge of the header.
        let x = r.left();
        let y = r.top() + 22.;
        label(
            ui,
            x + 5.,
            y,
            "QQ 音乐队列",
            TYPE_EMPTY_TITLE,
            WEIGHT_BOLD,
            FG,
            (r.width() - 49.).min(115.),
        );
        label(
            ui,
            x + 126.,
            y + 1.,
            format!("{} 首", self.slots.len()),
            TYPE_UI,
            WEIGHT_MEDIUM,
            DIM,
            r.width() - 170.,
        );
        let list = Rect::from_min_max(r.min + vec2(0., 54.), r.max - vec2(0., 4.));
        if !list.is_positive() {
            return None;
        }
        if self.is_empty() {
            txt(
                ui,
                list.center(),
                Align2::CENTER_CENTER,
                "队列为空",
                TYPE_ROW,
                WEIGHT_MEDIUM,
                DIM,
                list.width(),
            );
            return None;
        }
        let mut clicked = None;
        ui.scope_builder(
            UiBuilder::new()
                .id_salt("qq-lineup")
                .max_rect(list)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(list));
                ui.spacing_mut().item_spacing.y = GAP;
                let mut scroll = ScrollArea::vertical()
                    .id_salt(SCROLL)
                    .auto_shrink([false; 2]);
                // Reveal a newly selected off-screen row once. Leave subsequent
                // manual scrolling and clicks on already visible rows alone.
                if std::mem::take(&mut self.reveal)
                    && let Some(index) = self.shuffle.slot
                {
                    let id = ui.make_persistent_id(Id::new(SCROLL));
                    let offset = scroll_area::State::load(ui.ctx(), id).map_or(0., |s| s.offset.y);
                    let top = index as f32 * (HEIGHT + GAP);
                    if top < offset || top + HEIGHT > offset + list.height() {
                        let end = self.slots.len() as f32 * (HEIGHT + GAP) - GAP;
                        let center = top - (list.height() - HEIGHT) * 0.5;
                        let offset = center.min(end - list.height()).max(0.);
                        scroll = scroll.vertical_scroll_offset(offset);
                    }
                }
                scroll.show_rows(ui, HEIGHT, self.slots.len(), |ui, visible| {
                    for i in visible {
                        let slot = self.slots[i];
                        let width = (ui.available_width() - 8.).max(1.);
                        let (_, row) = ui.allocate_space(vec2(width, HEIGHT));
                        let response = hit(ui, row, ("qq-jump", slot));
                        let active = self.shuffle.slot == Some(i);
                        paint_row(
                            ui,
                            &response,
                            &self.songs[slot],
                            i,
                            active.then_some(playing),
                        );
                        if response.clicked() {
                            clicked = Some(slot);
                        }
                    }
                });
            },
        );
        clicked
    }
}

fn paint_row(ui: &Ui, response: &Response, song: &QqSong, index: usize, current: Option<bool>) {
    let r = response.rect;
    let y = r.center().y;
    let hover = response.hovered() || response.has_focus();
    let marker = pos2(r.left() + 24., y);
    if let Some(playing) = current {
        ui.painter().rect(
            r,
            12.,
            ACC.gamma_multiply(if hover { 0.17 } else { 0.12 }),
            Stroke::new(1_f32, ACC.gamma_multiply(0.16)),
            StrokeKind::Inside,
        );
        let symbol = if playing { S::VolumeLow } else { S::PauseFill };
        draw(ui, marker.x, y, 17., symbol, ACC);
    } else {
        if hover {
            let alpha = if response.is_pointer_button_down_on() {
                24
            } else {
                14
            };
            ui.painter().rect_filled(r, 12., pale(alpha));
        }
        txt(
            ui,
            marker,
            Align2::CENTER_CENTER,
            (index + 1).to_string(),
            TYPE_NOTE,
            WEIGHT_REGULAR,
            DIM,
            40.,
        );
    }
    let x = r.left() + 48.;
    let timed = r.width() >= 220. && song.duration.is_finite() && song.duration > 0.;
    let width = r.right() - x - if timed { 70. } else { 10. };
    let title = if song.title.is_empty() {
        "未命名歌曲"
    } else {
        &song.title
    };
    let artist = if song.artist.is_empty() {
        "未知歌手"
    } else {
        &song.artist
    };
    let color = if current.is_some() { ACC } else { FG };
    label(ui, x, y - 10., title, TYPE_ROW, WEIGHT_MEDIUM, color, width);
    label(
        ui,
        x,
        y + 10.,
        artist,
        TYPE_META,
        WEIGHT_REGULAR,
        DIM,
        width,
    );
    if timed {
        txt(
            ui,
            pos2(r.right() - 12., y),
            Align2::RIGHT_CENTER,
            clock_text(song.duration),
            TYPE_META,
            WEIGHT_REGULAR,
            DIM,
            52.,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(mid: &str) -> QqSong {
        QqSong {
            title: mid.into(),
            artist: "Artist".into(),
            mid: mid.into(),
            duration: 123.,
            ..Default::default()
        }
    }

    #[test]
    fn enqueue_keeps_unfiltered_slots_and_current_metadata_stable() {
        let mut q = Lineup::default();
        let mut original = ["", "A", "?", "A", "B", ""].map(song);
        original[3].title = "第二条记录".into();
        assert!(q.replace(original.to_vec(), 3));
        assert!(q.enqueue(song("B"), false, 0));
        assert!(q.enqueue(song("C"), true, 0));
        assert!(q.enqueue(song("D"), true, 0));
        assert!(q.enqueue(song("E"), false, 0));
        assert_eq!(q.slot(), Some(3));
        assert_eq!(q.current(), Some(&original[3]));
        assert_eq!(q.songs[..original.len()], original);
        assert_eq!(q.slots, [1, 3, 8, 7, 4, 6, 9]);
        assert!(!q.select(2));
        let mut details = song("A");
        details.title = "补充标题".into();
        q.update_current(details).unwrap();
        assert_eq!(q.songs[1].title, "A");
        assert_eq!(q.songs[3].title, "补充标题");
        for slot in [8, 7, 4, 6, 9, 1, 3] {
            assert!(q.step(false, true, 0));
            assert_eq!(q.slot(), Some(slot));
        }
        assert!(q.select(7));
        assert_eq!(q.current().unwrap().mid, "C");
        assert!(q.select(4));
        assert_eq!(q.slot(), Some(4));
    }

    #[test]
    fn explicit_twins_and_consecutive_requests_win_once_in_every_mode() {
        for mode in 0..=3 {
            let mut q = Lineup::default();
            assert!(q.replace(["A", "", "A", "B"].map(song).into(), 2));
            for (mid, title) in [("C", "先点"), ("A", "后点"), ("A", "最后点")] {
                let mut request = song(mid);
                request.title = title.into();
                assert!(q.enqueue(request, true, mode));
            }
            assert_eq!(q.slot(), Some(2));
            for (slot, title) in [(6, "最后点"), (5, "后点"), (4, "先点")] {
                assert!(q.step(false, true, mode));
                assert_eq!(q.slot(), Some(slot));
                assert_eq!(q.current().unwrap().title, title);
            }
            if mode == 1 {
                assert!(q.step(false, true, mode));
                assert_eq!(q.slot(), Some(4));
            }
            // In shuffle the only unplayed MID in this round is B.
            assert!(q.step(false, mode != 1, mode));
            assert_eq!(q.slot(), Some(3));
            if mode == 3 {
                assert!(!q.step(false, true, mode));
            }
        }
    }

    #[test]
    fn shuffle_previous_and_forward_use_occurrences_even_after_more_insertions() {
        let mut q = Lineup::default();
        assert!(q.replace(["A", "B", "", "A"].map(song).into(), 3));
        assert!(q.step(false, true, 2));
        assert_eq!(q.slot(), Some(1));
        assert!(q.enqueue(song("A"), true, 2));
        assert!(q.enqueue(song("B"), true, 2));
        assert!(q.step(false, false, 2));
        assert_eq!(q.slot(), Some(5));
        assert!(q.step(false, true, 2));
        assert_eq!(q.slot(), Some(4));
        for slot in [5, 1, 3] {
            assert!(q.step(true, false, 2));
            assert_eq!(q.slot(), Some(slot));
        }
        for slot in [1, 5, 4] {
            assert!(q.step(false, false, 2));
            assert_eq!(q.slot(), Some(slot));
        }
    }

    #[test]
    fn mode_change_keeps_requests_and_replacement_resets_them() {
        let mut q = Lineup::default();
        assert!(q.replace(["A", "B"].map(song).into(), 0));
        assert!(q.enqueue(song("X"), true, 2));
        assert!(q.enqueue(song("Y"), true, 2));
        assert!(q.step(false, false, 1));
        assert_eq!(q.slot(), Some(3));
        assert!(q.step(false, true, 2));
        assert_eq!(q.slot(), Some(2));
        assert!(q.enqueue(song("Z"), true, 2));
        assert!(q.replace(["M", "N"].map(song).into(), 0));
        assert!(q.step(false, true, 1));
        assert_eq!(q.slot(), Some(0));
        assert!(q.enqueue(song("M"), true, 1));
        assert!(q.select(2));
        assert!(q.step(false, false, 1));
        assert_eq!(q.slot(), Some(1));
    }

    #[test]
    fn enqueue_rejects_bad_input_without_disturbing_history_or_pending_requests() {
        let mut q = Lineup::default();
        assert!(!q.enqueue(song("A"), true, 0));
        assert!(q.replace(["A", "B"].map(song).into(), 0));
        assert!(q.step(false, true, 2));
        assert!(q.enqueue(song("C"), true, 2));
        let oversized = "A".repeat(65);
        for mid in ["", "?", "a/b", "空", oversized.as_str()] {
            assert!(!q.enqueue(song(mid), true, 1));
            assert!(!q.enqueue(song(mid), false, 1));
        }
        assert_eq!(q.slots, [0, 1, 2]);
        assert_eq!(q.slot(), Some(1));
        assert!(q.step(false, true, 2));
        assert_eq!(q.slot(), Some(2));
        assert!(q.step(true, false, 2));
        assert_eq!(q.slot(), Some(1));
        assert!(q.step(true, false, 2));
        assert_eq!(q.slot(), Some(0));
    }

    #[test]
    fn capacity_counts_sparse_rows_and_never_overwrites_a_slot() {
        let mut q = Lineup::default();
        let mut rows = vec![QqSong::default(); MAX_SONGS - 1];
        rows[1] = song("A");
        assert!(q.replace(rows, 1));
        assert!(q.enqueue(song(&"B".repeat(64)), true, 1));
        assert!(!q.enqueue(song("C"), true, 1));
        assert!(!q.enqueue(song("D"), false, 1));
        assert_eq!(q.songs.len(), MAX_SONGS);
        assert_eq!(q.slot(), Some(1));
        assert!(q.step(false, true, 1));
        assert_eq!(q.slot(), Some(MAX_SONGS - 1));
    }

    #[test]
    fn invalid_targets_preserve_selection_and_shuffle_history() {
        let mut q = Lineup::default();
        assert!(q.is_empty());
        assert!(q.current().is_none() && q.slot().is_none());
        assert!(!q.step(false, true, 0));
        assert!(!q.replace(vec![], 0));
        let valid = "A".repeat(64);
        assert!(q.replace(vec![song(&valid), song(""), song("b")], 0));
        assert!(q.step(false, false, 2));
        assert_eq!(q.slot(), Some(2));
        let too_long = "X".repeat(65);
        for bad in ["", " ", "A/B", "A#frag", "中", too_long.as_str()] {
            assert!(!q.replace(vec![song("other"), song(bad)], 1));
        }
        assert!(!q.replace(vec![song("other")], 1));
        assert!(!q.select(1) && !q.select(usize::MAX));
        assert_eq!(q.current().unwrap().mid, "b");
        assert!(q.step(true, false, 2));
        assert_eq!(q.current().unwrap().mid, valid);
    }

    #[test]
    fn repeat_and_sequential_modes_keep_original_occurrences_across_gaps() {
        let mut q = Lineup::default();
        let mut songs = ["", "a", "?", "a", "b", ""].map(song);
        songs[3].title = "Second listing".into();
        assert!(q.replace(songs.into(), 3));
        assert_eq!(q.current().unwrap().title, "Second listing");
        assert!(q.step(true, false, 0));
        assert_eq!(q.slot(), Some(1));
        assert!(q.step(false, true, 0));
        assert_eq!(q.slot(), Some(3));
        assert!(q.step(false, true, 1));
        assert_eq!(q.slot(), Some(3));
        assert!(q.step(false, false, 1));
        assert_eq!(q.slot(), Some(4));
        assert!(!q.step(false, true, 3));
        assert_eq!(q.slot(), Some(4));
        assert!(q.step(false, false, 3));
        assert_eq!(q.slot(), Some(1));
        assert!(q.step(true, false, 0));
        assert_eq!(q.slot(), Some(4));
        assert!(q.select(3));
        assert_eq!(q.current().unwrap().title, "Second listing");
    }

    #[test]
    fn shuffle_uses_mid_identity_and_previous_restores_the_exact_duplicate() {
        let mut q = Lineup::default();
        assert!(q.replace(["a", "", "a", "b", "c", "b"].map(song).into(), 2));
        assert!(q.step(false, true, 2));
        let first = q.slot();
        assert!(q.step(false, true, 2));
        assert!(matches!(
            (first, q.slot()),
            (Some(3), Some(4)) | (Some(4), Some(3))
        ));
        assert!(q.step(true, false, 2));
        assert_eq!(q.slot(), first);
        assert!(q.step(true, false, 2));
        assert_eq!(q.slot(), Some(2));
        assert!(q.step(false, false, 2));
        let before_change = q.slot();
        assert!(q.step(false, true, 1));
        assert!(q.step(true, false, 2));
        assert_eq!(q.slot(), before_change);
        assert!(q.replace(vec![song("single")], 0));
        assert!(q.step(true, false, 2));
        assert_eq!(q.slot(), Some(0));
        assert!(!q.step(false, true, 3));
    }

    #[test]
    fn virtual_list_reveals_tail_and_click_reports_original_slot_without_selecting() {
        let mut q = Lineup::default();
        let songs = (0..10_000)
            .map(|i| QqSong {
                title: format!("Row{i}"),
                ..song(if i == 0 { "" } else { "same" })
            })
            .collect();
        assert!(q.replace(songs, 9_999));
        let ctx = Context::default();
        let mut fonts = FontDefinitions::default();
        let fallback = fonts.families[&FontFamily::Proportional].clone();
        for name in ["Bold", "Medium"] {
            fonts
                .families
                .insert(FontFamily::Name(name.into()), fallback.clone());
        }
        ctx.set_fonts(fonts);
        let area = rect(0., 0., 320., 270.);
        let mut frame = |events| {
            let mut clicked = None;
            let input = RawInput {
                screen_rect: Some(area),
                events,
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                    clicked = q.show(ui, area, true).or(clicked);
                });
            });
            let mut labels = HashMap::new();
            for shape in out.shapes {
                if let Shape::Text(t) = shape.shape
                    && t.galley.text().starts_with("Row")
                {
                    labels.insert(
                        t.galley.text().to_owned(),
                        t.visual_bounding_rect().center(),
                    );
                }
            }
            (clicked, labels)
        };
        let (clicked, labels) = frame(vec![]);
        assert_eq!(clicked, None);
        assert!(labels.len() <= 6 && labels.contains_key("Row9999"));
        let pos = labels["Row9998"];
        let press = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let (clicked, _) = frame(vec![Event::PointerMoved(pos), press(true), press(false)]);
        assert_eq!(clicked, Some(9_998));
        assert_eq!(q.slot(), Some(9_999));
    }
}
