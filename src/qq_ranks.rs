//! The public charts are independent of account recommendations.
use super::rows;
use crate::{
    design::*,
    qq_native::{self, Chart},
};
use egui::*;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

#[derive(Default)]
pub(super) struct Ranks {
    entries: Vec<Chart>,
    pending: Option<Receiver<Result<Vec<Chart>, String>>>,
    error: Option<String>,
    groups: Vec<String>,
    selected: usize,
    reset: bool,
}

impl Ranks {
    fn start(&mut self, ctx: &Context) {
        if self.pending.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let wake = ctx.clone();
        self.error = None;
        if thread::Builder::new()
            .name("Luma charts".into())
            .spawn(move || {
                if tx.send(qq_native::charts()).is_ok() {
                    wake.request_repaint();
                }
            })
            .is_ok()
        {
            self.pending = Some(rx);
        } else {
            self.error = Some("暂时无法启动排行榜加载".to_owned());
        }
    }
    fn poll(&mut self) {
        let Some(rx) = &self.pending else {
            return;
        };
        let reply = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("排行榜加载中断，请重试".to_owned()),
        };
        self.pending = None;
        match reply {
            Ok(entries) if !entries.is_empty() => {
                let selected = self.groups.get(self.selected);
                let mut groups = vec!["全部".to_owned()];
                for row in &entries {
                    if !row.group.is_empty() && !groups.contains(&row.group) {
                        groups.push(row.group.clone());
                    }
                }
                self.selected = selected
                    .and_then(|name| groups.iter().position(|g| g == name))
                    .unwrap_or_default();
                self.groups = groups;
                self.reset = true;
                self.entries = entries;
                self.error = None;
            }
            Ok(_) => self.error = Some("暂时没有可用榜单".to_owned()),
            Err(message) => self.error = Some(message),
        }
    }
    pub(super) fn show(&mut self, ui: &mut Ui, area: Rect) -> Option<(i64, String)> {
        if self.entries.is_empty() && self.error.is_none() {
            self.start(ui.ctx());
        }
        self.poll();
        let controls = rect(area.left(), area.top(), area.width() - 110., 38.);
        let refresh = rect(area.right() - 94., area.top(), 92., 32.);
        if self.pending.is_some() {
            Spinner::new()
                .size(19.)
                .color(ACC)
                .paint_at(ui, center(refresh.center().x, refresh.center().y, 20., 20.));
        } else if pill(
            ui,
            refresh,
            Some(S::Refresh),
            if self.error.is_some() {
                "重试"
            } else {
                "刷新"
            },
            false,
        ) {
            self.start(ui.ctx());
            ui.ctx().request_repaint();
        }
        if self.entries.is_empty() {
            if self.pending.is_some() {
                loading_state(ui, area, "正在读取 QQ 音乐榜单…");
            } else {
                state_message(
                    ui,
                    area,
                    Some(S::MusicNote),
                    self.error.as_deref().unwrap_or("暂时没有可用榜单"),
                    "点击右上角刷新重试",
                    0.09,
                );
            }
            return None;
        }
        ui.scope_builder(
            UiBuilder::new()
                .id_salt("qq-chart-groups")
                .max_rect(controls)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(controls));
                ScrollArea::horizontal()
                    .id_salt("groups")
                    .auto_shrink([false; 2])
                    .scroll_bar_visibility(scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        for (i, name) in self.groups.iter().enumerate() {
                            let w = (name.chars().count() as f32 * 14. + 32.).clamp(64., 144.);
                            let (_, r) = ui.allocate_space(vec2(w, 32.));
                            let action = hit(ui, r, ("group", i));
                            let on = i == self.selected;
                            if on || action.hovered() || action.has_focus() {
                                ui.painter().rect_filled(
                                    r,
                                    12.,
                                    if on { OPTION_SELECTED } else { pale(13) },
                                );
                            }
                            if action.has_focus() {
                                focus_ring(ui, r, 12.);
                            }
                            txt(
                                ui,
                                r.center(),
                                Align2::CENTER_CENTER,
                                name,
                                TYPE_UI,
                                WEIGHT_MEDIUM,
                                if on { ACC } else { DIM },
                                w - 9.,
                            );
                            if action.clicked() && !on {
                                self.selected = i;
                                self.reset = true;
                                ui.ctx().request_repaint();
                            }
                        }
                    });
            },
        );
        let mut top = area.top() + 44.;
        if let Some(error) = &self.error {
            label(
                ui,
                area.left(),
                top + 10.,
                error,
                TYPE_META,
                WEIGHT_MEDIUM,
                DIM,
                area.width(),
            );
            top += 26.;
        }
        let group = &self.groups[self.selected];
        let visible = self
            .entries
            .iter()
            .filter(|entry| self.selected == 0 || entry.group == *group)
            .collect::<Vec<_>>();
        let area = Rect::from_min_max(pos2(area.left(), top), area.max);
        rows(
            ui,
            area,
            "qq-public-charts",
            visible.len(),
            std::mem::take(&mut self.reset),
            |ui, r, i| {
                let entry = visible[i];
                let resp = hit(ui, r, ("chart", entry.id));
                let hot = resp.hovered() || resp.has_focus();
                if hot {
                    ui.painter().rect_filled(r, 12., pale(13));
                }
                if resp.has_focus() {
                    focus_ring(ui, r, 12.);
                }
                let y = r.center().y;
                txt(
                    ui,
                    pos2(r.left() + 25., y),
                    Align2::CENTER_CENTER,
                    format!("{:02}", i + 1),
                    TYPE_ROW,
                    WEIGHT_MEDIUM,
                    if hot { ACC } else { QUIET },
                    42.,
                );
                let subtitle = match (
                    entry.subtitle.is_empty(),
                    entry.group.is_empty() || self.selected != 0,
                ) {
                    (false, false) => format!("{}  ·  {}", entry.group, entry.subtitle),
                    (false, true) => entry.subtitle.clone(),
                    (true, false) => entry.group.clone(),
                    _ => String::new(),
                };
                let x = r.left() + 56.;
                label(
                    ui,
                    x,
                    if subtitle.is_empty() { y } else { y - 10. },
                    &entry.name,
                    TYPE_ROW,
                    WEIGHT_MEDIUM,
                    if hot { ACC } else { FG },
                    r.width() - 118.,
                );
                if !subtitle.is_empty() {
                    label(
                        ui,
                        x,
                        y + 13.,
                        subtitle,
                        TYPE_META,
                        WEIGHT_REGULAR,
                        DIM,
                        r.width() - 118.,
                    );
                }
                draw(
                    ui,
                    r.right() - 25.,
                    y,
                    16.,
                    S::ChevronForward,
                    if hot { ACC } else { DIM },
                );
                resp.clicked().then(|| (entry.id, entry.name.clone()))
            },
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn row(id: i64, group: &str) -> Chart {
        Chart {
            id,
            group: group.into(),
            name: format!("榜单 {id}"),
            subtitle: "更新".into(),
        }
    }
    fn answer(ranks: &mut Ranks, response: Result<Vec<Chart>, String>) {
        let (s, r) = mpsc::channel();
        ranks.pending = Some(r);
        s.send(response).unwrap();
        ranks.poll();
    }
    #[test]
    fn refresh_preserves_group_by_name_and_does_not_clear_good_rows_on_failure() {
        let mut page = Ranks::default();
        answer(
            &mut page,
            Ok(vec![row(1, "甲"), row(2, "乙"), row(3, "乙")]),
        );
        assert_eq!(page.groups, ["全部", "甲", "乙"]);
        page.selected = 2;
        answer(&mut page, Err("连接中断".into()));
        assert_eq!(page.entries.len(), 3);
        assert!(page.error.is_some());
        answer(&mut page, Ok(vec![row(4, "乙"), row(5, "丙")]));
        assert_eq!(page.selected, 1);
        assert!(page.error.is_none());
        answer(&mut page, Ok(vec![row(6, "丁")]));
        assert_eq!(page.selected, 0);
    }
}
