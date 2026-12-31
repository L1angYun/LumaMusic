//! A relocation always starts with a folder chosen by the listener. Show the
//! proposed old and new paths and edit library references only on confirmation.
use super::*;
use crate::relocate::Plan;

pub(super) struct Review {
    plan: Plan,
    selected: Vec<bool>,
}

impl Review {
    pub(super) fn new(plan: Plan) -> Self {
        Self {
            selected: vec![true; plan.matches.len()],
            plan,
        }
    }
    fn confirmed(mut self) -> Plan {
        let mut flags = self.selected.into_iter();
        self.plan.matches.retain(|_| flags.next().unwrap_or(false));
        self.plan
    }
}

impl App {
    pub(super) fn find_moved(&mut self) {
        if self.busy > 0 {
            self.say("曲库正在更新，请稍后再试");
            return;
        }
        if self.lib.tracks.is_empty() {
            self.say("请先将音乐加入曲库");
            return;
        }
        if let Some(folder) = rfd::FileDialog::new()
            .set_title("选择移动后存放音乐的文件夹")
            .pick_folder()
        {
            let tracks = self.lib.tracks.clone();
            self.busy += 1;
            worker(self.ctx.clone(), self.tx.clone(), folder, move |folder| {
                Msg::Relocate(crate::relocate::scan(tracks, &folder))
            });
        }
    }

    pub(super) fn review_moved(&mut self, ui: &mut Ui) {
        let Some(review) = &mut self.relocation else {
            return;
        };
        let mut apply = false;
        let mut cancel = false;
        let response = Modal::new(Id::new("relocate-files"))
            .frame(
                Frame::window(ui.style())
                    .inner_margin(23.)
                    .corner_radius(18.),
            )
            .show(ui.ctx(), |ui| {
                ui.set_width(560.);
                ui.spacing_mut().item_spacing.y = 10.;
                ui.spacing_mut().interact_size.y = 33.;
                ui.label(
                    RichText::new("找回移动的歌曲")
                        .font(font(TYPE_SECTION, WEIGHT_BOLD))
                        .color(FG),
                );
                let plan = &review.plan;
                let matched = plan.matches.len();
                let summary = if plan.missing == 0 {
                    "当前曲库中没有需要重新定位的文件。".into()
                } else {
                    format!(
                        "原位置缺失 {} 首   ·   可找回 {matched} 首   ·   有多个候选 {} 首",
                        plan.missing, plan.ambiguous
                    )
                };
                ui.label(summary);
                if matched > 0 {
                    ui.label(
                        RichText::new("请核对新位置。勾选后只更新曲库中的路径，音频文件留在原处。")
                            .size(14.)
                            .color(DIM),
                    );
                    ScrollArea::vertical()
                        .id_salt("relink-preview")
                        .max_height(272.)
                        .show_rows(ui, 80., matched, |ui, range| {
                            for idx in range {
                                let entry = &plan.matches[idx];
                                let (row, _) = ui.allocate_exact_size(
                                    vec2(ui.available_width() - 10., 80.),
                                    Sense::hover(),
                                );
                                let x = row.left() + 33.;
                                let w = row.width() - 44.;
                                let title = format!("{}    ·    {}", entry.title, entry.artist);
                                ui.put(
                                    rect(row.left(), row.top() + 1., 25., 26.),
                                    Checkbox::without_text(&mut review.selected[idx]),
                                );
                                label(
                                    ui,
                                    x,
                                    row.top() + 14.,
                                    title,
                                    TYPE_ROW,
                                    WEIGHT_MEDIUM,
                                    FG,
                                    w,
                                );
                                label(
                                    ui,
                                    x,
                                    row.top() + 39.,
                                    format!("原位置   {}", entry.from.display()),
                                    TYPE_META,
                                    WEIGHT_REGULAR,
                                    DIM,
                                    w,
                                );
                                label(
                                    ui,
                                    x,
                                    row.top() + 63.,
                                    format!("新位置   {}", entry.to.display()),
                                    TYPE_META,
                                    WEIGHT_REGULAR,
                                    ACC,
                                    w,
                                );
                                ui.interact(
                                    row.shrink2(vec2(32., 0.)),
                                    Id::new(("relink-path", idx)),
                                    Sense::hover(),
                                )
                                .on_hover_text(format!(
                                    "{}\n→ {}",
                                    entry.from.display(),
                                    entry.to.display()
                                ));
                            }
                        });
                } else if plan.missing > 0 {
                    ui.label("没有找到能唯一确认的新位置，请选择其他文件夹。");
                }

                ui.horizontal(|ui| {
                    cancel = ui
                        .button(if matched > 0 { "取消" } else { "关闭" })
                        .clicked();
                    if matched > 0 {
                        let n = review.selected.iter().filter(|&&v| v).count();
                        if ui
                            .button(if n == matched {
                                "取消全选"
                            } else {
                                "全选"
                            })
                            .clicked()
                        {
                            review.selected.fill(n != matched);
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let label = RichText::new(format!("更新 {n} 首"))
                                .color(BASE)
                                .font(font(TYPE_UI, WEIGHT_MEDIUM));
                            apply = ui
                                .add_enabled(
                                    n > 0,
                                    Button::new(label)
                                        .fill(ACC)
                                        .min_size(vec2(116., 36.))
                                        .corner_radius(18.),
                                )
                                .clicked();
                        });
                    }
                });
            });
        if cancel || response.should_close() {
            self.relocation = None;
        } else if apply && let Some(review) = self.relocation.take() {
            let confirmed = review.confirmed();
            let expected = confirmed.matches.len();
            let updated = crate::relocate::apply(&mut self.lib, &confirmed);
            if updated > 0 {
                self.dirty = true;
                self.catalog_cache.invalidate();
                self.qq.library_changed();
                if self.remote.is_none() {
                    self.load_art(ui.ctx());
                }
            }
            self.say(if expected == updated {
                format!("已找回 {updated} 首歌曲")
            } else {
                format!(
                    "已更新 {updated} 首，跳过 {} 个已变化的文件",
                    expected - updated
                )
            });
        }
    }
}
