//! Review an incoming QQ playlist before changing an existing snapshot.
use super::*;
use crate::{
    library::QqList,
    qq_refresh::{Preview, compare},
};
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Updates {
    current: Option<Review>,
    pending: VecDeque<QqList>,
}
struct Review {
    incoming: QqList,
    indices: Vec<usize>,
    selected: usize,
    preview: Preview,
    acknowledge_lost: bool,
}
impl Updates {
    pub(super) fn reviewing(&self) -> bool {
        self.current.is_some()
    }
}

fn same_source(a: &QqList, b: &QqList) -> bool {
    if a.is_likes() || b.is_likes() {
        return false;
    }
    match (a.source_id, b.source_id) {
        (Some(id), Some(other)) => id > 0 && id == other,
        (None, None) => !a.name.trim().is_empty() && a.name.trim() == b.name.trim(),
        _ => false,
    }
}

pub(super) fn unique_name(lists: &[QqList], name: &str) -> String {
    if !lists.iter().any(|l| l.name == name) {
        return name.to_owned();
    }
    let names: HashSet<_> = lists.iter().map(|l| l.name.as_str()).collect();
    let mut i = 2;
    loop {
        let candidate = format!("{name} ({i})");
        if !names.contains(candidate.as_str()) {
            return candidate;
        }
        i += 1;
    }
}

#[derive(PartialEq)]
enum Decision {
    Review,
    Cancel,
    Separate,
    Replace,
    Existing,
}

impl Review {
    fn can_replace(&self) -> bool {
        !self.incoming.partial
            && self.preview.changed
            && (self.preview.lost_choices == 0 || self.acknowledge_lost)
    }

    fn show(&mut self, ui: &mut Ui, lists: &[QqList]) -> Decision {
        let mut decision = Decision::Review;
        let dialog = Modal::new(Id::new("qq-playlist-review"))
            .frame(
                Frame::window(ui.style())
                    .inner_margin(24.)
                    .corner_radius(18.),
            )
            .show(ui.ctx(), |ui| {
                ui.set_width(412.);
                ui.spacing_mut().item_spacing = vec2(8., 12.);
                ui.spacing_mut().interact_size.y = 35.;
                ui.label(RichText::new("核对歌单变化").font(font(21., 2)).color(FG));
                ui.add(
                    Label::new(
                        RichText::new(&self.incoming.name)
                            .font(font(17., 1))
                            .color(ACC),
                    )
                    .truncate(),
                );
                if self.indices.len() > 1 {
                    let previous = self.selected;
                    ComboBox::from_id_salt("compare-qq-list")
                        .width(400.)
                        .selected_text(format!(
                            "原歌单 · {} · {} 首",
                            lists[previous].name,
                            lists[previous].songs.len()
                        ))
                        .truncate()
                        .show_ui(ui, |ui| {
                            for &index in &self.indices {
                                ui.selectable_value(
                                    &mut self.selected,
                                    index,
                                    format!(
                                        "{} · {} 首",
                                        lists[index].name,
                                        lists[index].songs.len()
                                    ),
                                );
                            }
                        });
                    if self.selected != previous {
                        self.preview = compare(&lists[self.selected], &self.incoming);
                        self.acknowledge_lost = false;
                    }
                }
                let old = &lists[self.selected];
                let p = &self.preview;
                if self.incoming.partial {
                    ui.label("目前只有部分歌曲。继续加载后再更新，或将已加载的歌曲单独保存。");
                } else if p.changed {
                    ui.label(format!(
                        "{} 首 → {} 首     新增 {}     移除 {}     调序 {}",
                        old.songs.len(),
                        self.incoming.songs.len(),
                        p.added,
                        p.removed,
                        p.moved
                    ));
                    ui.label(
                        RichText::new(format!(
                            "保留 {} 项版本选择。更新只影响本机歌单。",
                            p.kept_choices
                        ))
                        .color(DIM),
                    );
                    if p.newly_paused > 0 {
                        ui.label(format!(
                            "另有 {} 首会停用自动匹配，请在本机重新选择录音。",
                            p.newly_paused
                        ));
                    }
                    if p.lost_choices > 0 {
                        ui.label(
                            RichText::new(format!(
                                "有 {} 项选择无法沿用，可能是歌曲移除、版本或重复次数改变。",
                                p.lost_choices
                            ))
                            .color(HEART),
                        );
                        ui.checkbox(&mut self.acknowledge_lost, "我知道更新后会丢失这些选择");
                    }
                } else {
                    ui.label("已保存的曲目和顺序相同，原有版本选择会保留。");
                }

                ui.horizontal(|ui| {
                    if ui.button("取消").clicked() {
                        decision = Decision::Cancel;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if !self.incoming.partial {
                            let title = if p.changed {
                                "更新歌单"
                            } else {
                                "查看已有歌单"
                            };
                            let primary =
                                Button::new(RichText::new(title).font(font(14., 1)).color(BASE))
                                    .fill(ACC)
                                    .min_size(vec2(113., 36.))
                                    .corner_radius(18.);
                            if ui
                                .add_enabled(!p.changed || self.can_replace(), primary)
                                .clicked()
                            {
                                decision = if p.changed {
                                    Decision::Replace
                                } else {
                                    Decision::Existing
                                };
                            }
                        }
                        if ui.button("另存为新歌单").clicked() {
                            decision = Decision::Separate;
                        }
                    });
                });
            });
        if dialog.should_close() {
            Decision::Cancel
        } else {
            decision
        }
    }
}

impl App {
    pub(super) fn stage_playlist(&mut self, list: QqList) {
        self.updates.pending.push_back(list);
        self.next_import();
    }

    fn next_import(&mut self) {
        while !self.updates.reviewing() {
            let Some(incoming) = self.updates.pending.pop_front() else {
                break;
            };
            let indices: Vec<_> = self
                .lib
                .qq_lists
                .iter()
                .enumerate()
                .filter_map(|(i, old)| same_source(old, &incoming).then_some(i))
                .collect();
            if let Some(&selected) = indices.first() {
                let preview = compare(&self.lib.qq_lists[selected], &incoming);
                self.updates.current = Some(Review {
                    incoming,
                    indices,
                    selected,
                    preview,
                    acknowledge_lost: false,
                });
            } else {
                self.add_snapshot(incoming);
            }
        }
    }

    fn open_snapshot(&mut self, i: usize) {
        self.page = Page::Qq;
        self.deep = false;
        self.queue_open = false;
        self.query.clear();
        self.qq.library_changed();
        self.qq.select_list(i);
    }
    fn add_snapshot(&mut self, mut list: QqList) {
        list.name = unique_name(&self.lib.qq_lists, &list.name);
        let count = list.songs.len();
        let paused = (0..count)
            .filter(|&i| list.binding(i) == library::QqBinding::Disabled)
            .count();
        let i = self.lib.qq_lists.len();
        self.lib.qq_lists.push(list);
        self.open_snapshot(i);
        self.dirty = true;
        self.say(if paused == 0 {
            format!("已保存 {count} 首歌曲到「本机歌单」")
        } else {
            format!("已导入 {count} 首，有 {paused} 首已停用自动匹配。点击「已停用」可重选录音")
        });
    }

    pub(super) fn playlist_review(&mut self, ui: &mut Ui) {
        let Some(mut review) = self.updates.current.take() else {
            return;
        };
        match review.show(ui, &self.lib.qq_lists) {
            Decision::Review => {
                self.updates.current = Some(review);
                return;
            }
            Decision::Replace if review.can_replace() => {
                self.lib.qq_lists[review.selected] = review.preview.updated;
                self.open_snapshot(review.selected);
                self.dirty = true;
                self.say(format!(
                    "已更新歌单，保留 {} 项版本选择",
                    review.preview.kept_choices
                ));
            }
            Decision::Separate => self.add_snapshot(review.incoming),
            Decision::Existing => self.open_snapshot(review.selected),
            _ => {}
        }
        self.next_import();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(id: Option<i64>, name: &str) -> QqList {
        let mut list = QqList::new(
            name.into(),
            vec![library::QqSong {
                title: "示例".into(),
                artist: "甲".into(),
                mid: "a".into(),
                ..Default::default()
            }],
        );
        list.source_id = id;
        list
    }
    #[test]
    fn identity_uses_source_before_title_and_copies_keep_distinct_names() {
        let a = sample(Some(7), "甲");
        assert!(same_source(&a, &sample(Some(7), "乙")));
        assert!(!same_source(&a, &sample(None, "甲")));
        assert!(!same_source(&a, &sample(Some(8), "甲")));
        assert!(same_source(&sample(None, "甲"), &sample(None, "甲 ")));
        assert_eq!(unique_name(&[a, sample(Some(7), "甲 (2)")], "甲"), "甲 (3)");
    }
    #[test]
    fn partial_and_lossy_updates_do_not_replace_silently() {
        let mut old = sample(Some(7), "甲");
        old.set_binding(0, library::QqBinding::Disabled);
        let mut incoming = sample(Some(7), "甲");
        incoming.songs[0].mid = "b".into();
        let mut review = Review {
            preview: compare(&old, &incoming),
            incoming,
            indices: vec![0],
            selected: 0,
            acknowledge_lost: false,
        };
        assert!(!review.can_replace());
        review.acknowledge_lost = true;
        assert!(review.can_replace());
        review.incoming.partial = true;
        assert!(!review.can_replace());
    }
}
