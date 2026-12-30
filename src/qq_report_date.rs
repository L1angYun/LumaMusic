//! Calendar selection only. A change invalidates the old result but never issues a query.
//! Skills me.md defines the start as midnight (Monday for weeks), without naming a
//! time zone. Display the same local calendar used when building the request.
use crate::{
    design::{DIM, HEART, font},
    qq_report::{Period, report_date},
};
use chrono::{Datelike, NaiveDate, TimeDelta};
use egui::{Button, Margin, RichText, TextEdit, Ui, vec2};

#[derive(Default)]
pub(super) struct ReportDate {
    day: DateField,
    week: DateField,
}

#[derive(Default)]
struct DateField {
    // None follows the local day/week. A historical selection stays fixed.
    pinned: Option<NaiveDate>,
    // Invalid edits must block a query, never silently reuse the last valid day.
    draft: Option<String>,
}

fn parse_date(input: &str) -> Result<NaiveDate, String> {
    let input = input.trim();
    let format = if input.len() == 8 && input.bytes().all(|b| b.is_ascii_digit()) {
        "%Y%m%d"
    } else if input.len() == 10
        && input.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        })
    {
        "%Y-%m-%d"
    } else {
        return Err("请按 YYYY-MM-DD 输入日期".into());
    };
    NaiveDate::parse_from_str(input, format)
        .ok()
        .filter(|d| d.year() > 0)
        .ok_or_else(|| "日期无效，请检查年月日".into())
}

impl DateField {
    fn selected(&self, period: Period, today: NaiveDate) -> Result<NaiveDate, String> {
        let picked = match self.draft.as_deref() {
            Some(input) => parse_date(input)?,
            None => self.pinned.unwrap_or(today),
        };
        if picked > today {
            return Err("日期不能晚于今天".into());
        }
        report_date(period, picked)
            .filter(|d| (1..=9999).contains(&d.year()))
            .ok_or_else(|| "日期超出可选范围".into())
    }

    fn choose(&mut self, date: NaiveDate, current: NaiveDate) {
        self.pinned = (date != current).then_some(date);
        self.draft = None;
    }

    fn step(&self, period: Period, today: NaiveDate, forward: bool) -> Option<NaiveDate> {
        let date = self.selected(period, today).ok()?;
        let step = match period {
            Period::Day => TimeDelta::days(1),
            Period::Week => TimeDelta::weeks(1),
            Period::Month => return None,
        };
        date.checked_add_signed(if forward { step } else { -step })
            .filter(|d| (1..=9999).contains(&d.year()) && *d <= today)
    }
}

impl ReportDate {
    pub(super) fn selected(
        &self,
        period: Period,
        today: NaiveDate,
    ) -> Result<Option<NaiveDate>, String> {
        match period {
            Period::Day => self.day.selected(period, today).map(Some),
            Period::Week => self.week.selected(period, today).map(Some),
            Period::Month => Ok(None),
        }
    }

    pub(super) fn is_current(&self, period: Period, today: NaiveDate) -> bool {
        matches!(self.selected(period, today), Ok(Some(day)) if Some(day) == report_date(period, today))
    }

    /// The caller owns cancellation, discarding stale comparisons and explicit submission.
    pub(super) fn show(&mut self, ui: &mut Ui, period: Period, today: NaiveDate) -> bool {
        let (field, title, previous, next, reset) = match period {
            Period::Day => (&mut self.day, "日期", "前一天", "下一天", "今天"),
            Period::Week => (&mut self.week, "所在周", "前周", "后周", "本周"),
            Period::Month => {
                ui.label(
                    RichText::new("月报按 QQ 音乐提供的月份显示，不能指定日期。")
                        .font(font(13., 0))
                        .color(DIM),
                );
                return false;
            }
        };
        let Some(current) = report_date(period, today) else {
            ui.colored_label(HEART, "当前日期超出可选范围");
            return false;
        };
        let mut changed = false;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = vec2(7., 4.);
            ui.spacing_mut().interact_size.y = 30.;
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(title).font(font(14., 1)));
                let older = field.step(period, today, false);
                if ui
                    .add_enabled(older.is_some(), Button::new(previous))
                    .clicked()
                    && let Some(day) = older
                {
                    field.choose(day, current);
                    changed = true;
                }
                let mut input = field.draft.clone().unwrap_or_else(|| {
                    field
                        .pinned
                        .unwrap_or(current)
                        .format("%Y-%m-%d")
                        .to_string()
                });
                let id = ui.make_persistent_id(("qq-report-date", period == Period::Week));
                let edit = ui
                    .add_sized(
                        [124., 30.],
                        TextEdit::singleline(&mut input)
                            .id(id)
                            .font(font(14., 0))
                            .margin(Margin::symmetric(8, 4))
                            .hint_text("YYYY-MM-DD")
                            .char_limit(32),
                    )
                    .on_hover_text(match period {
                        Period::Week => {
                            "输入周内任一天，按本机时区定位到周一。点击「查询报告」查看结果。"
                        }
                        _ => "可输入 YYYY-MM-DD 或 YYYYMMDD。点击「查询报告」查看结果。",
                    });
                if edit.changed() {
                    field.draft = Some(input);
                    changed = true;
                }
                if !edit.has_focus()
                    && field.draft.is_some()
                    && let Ok(date) = field.selected(period, today)
                {
                    field.choose(date, current);
                    // The field already painted the typed day, which can differ
                    // from the selected Monday or the canonical date format.
                    ui.ctx().request_repaint();
                }
                let newer = field.step(period, today, true);
                if ui.add_enabled(newer.is_some(), Button::new(next)).clicked()
                    && let Some(day) = newer
                {
                    field.choose(day, current);
                    changed = true;
                }
                let away = field.pinned.is_some() || field.draft.is_some();
                if ui.add_enabled(away, Button::new(reset)).clicked() {
                    field.choose(current, current);
                    changed = true;
                }
                let (note, color) = match field.selected(period, today) {
                    Ok(day) if period == Period::Week => {
                        let sunday = day + TimeDelta::days(6);
                        (
                            format!(
                                "本机时区 · {} 至 {}",
                                day.format("%m/%d"),
                                sunday.format("%m/%d")
                            ),
                            DIM,
                        )
                    }
                    Ok(day) => {
                        let weekday = ["一", "二", "三", "四", "五", "六", "日"]
                            [day.weekday().num_days_from_monday() as usize];
                        (format!("本机时区 · 星期{weekday}"), DIM)
                    }
                    Err(message) => (message, HEART),
                };
                ui.label(RichText::new(note).font(font(13., 0)).color(color));
            });
        });
        if changed {
            ui.ctx().request_repaint();
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    #[test]
    fn current_periods_roll_over_but_a_pinned_day_stays_put() {
        let sunday = date(2027, 1, 3);
        let monday = date(2027, 1, 4);
        let mut view = ReportDate::default();
        assert!(view.is_current(Period::Day, sunday));
        assert_eq!(view.selected(Period::Day, monday), Ok(Some(monday)));
        assert_eq!(
            view.selected(Period::Week, sunday),
            Ok(Some(date(2026, 12, 28)))
        );
        assert_eq!(view.selected(Period::Week, monday), Ok(Some(monday)));
        let previous = view.day.step(Period::Day, sunday, false).unwrap();
        view.day.choose(previous, sunday);
        assert!(!view.is_current(Period::Day, monday));
        assert_eq!(
            view.selected(Period::Day, monday),
            Ok(Some(date(2027, 1, 2)))
        );
        assert!(view.is_current(Period::Week, monday));
        view.day.choose(monday, monday);
        assert_eq!(
            view.selected(Period::Day, date(2027, 1, 5)),
            Ok(Some(date(2027, 1, 5)))
        );
    }

    #[test]
    fn direct_week_input_uses_monday_and_never_changes_the_day_or_month() {
        let today = date(2027, 1, 6);
        let mut view = ReportDate::default();
        view.week.draft = Some("20270101".into());
        assert_eq!(
            view.selected(Period::Week, today),
            Ok(Some(date(2026, 12, 28)))
        );
        assert_eq!(
            view.week.step(Period::Week, today, false),
            Some(date(2026, 12, 21))
        );
        let current = view.week.step(Period::Week, today, true).unwrap();
        assert_eq!(current, date(2027, 1, 4));
        view.week.choose(current, current);
        assert!(view.is_current(Period::Week, today));
        assert_eq!(view.week.step(Period::Week, today, true), None);
        assert_eq!(view.selected(Period::Day, today), Ok(Some(today)));
        assert_eq!(view.selected(Period::Month, today), Ok(None));
        assert!(!view.is_current(Period::Month, today));
    }

    #[test]
    fn invalid_and_future_drafts_cannot_fall_back_to_a_previous_success() {
        let today = date(2026, 2, 25);
        let mut view = ReportDate::default();
        view.day.choose(date(2026, 1, 1), today);
        for invalid in [
            "",
            "2026-02-",
            "2026-02-29",
            "0000-01-01",
            "2026-02-26",
            "20260225x",
        ] {
            view.day.draft = Some(invalid.into());
            assert!(view.selected(Period::Day, today).is_err(), "{invalid:?}");
            assert!(view.day.step(Period::Day, today, false).is_none());
            assert!(!view.is_current(Period::Day, today));
        }
        // Check the typed day before normalizing a future day in the current week.
        view.week.draft = Some("2026-02-26".into());
        assert!(view.selected(Period::Week, today).is_err());
        assert_eq!(view.selected(Period::Month, today), Ok(None));
        view.day.choose(today, today);
        assert!(view.is_current(Period::Day, today));
    }

    #[test]
    fn day_navigation_handles_leap_days_and_calendar_boundaries() {
        let today = date(2024, 3, 1);
        let mut field = DateField::default();
        assert_eq!(field.step(Period::Day, today, true), None);
        let leap = field.step(Period::Day, today, false).unwrap();
        assert_eq!(leap, date(2024, 2, 29));
        field.choose(leap, today);
        assert_eq!(field.step(Period::Day, today, true), Some(today));
        assert_eq!(
            field.step(Period::Day, today, false),
            Some(date(2024, 2, 28))
        );
        field.draft = Some("0001-01-01".into());
        assert_eq!(field.step(Period::Day, today, false), None);
        assert_eq!(field.step(Period::Week, today, false), None);
    }

    #[test]
    fn changing_the_report_day_does_not_compare_two_days_of_pc_time() {
        use crate::{qq_assistant::Devices, qq_report::DayComparison};
        use chrono::NaiveTime;
        let today = date(2026, 12, 28);
        let mut view = ReportDate::default();
        let mut comparison = DayComparison::default();
        let first = view.selected(Period::Day, today).unwrap().unwrap();
        comparison.record(first, NaiveTime::MIN, Devices::Pc, 60);
        comparison.record(first, NaiveTime::MIN, Devices::Mobile, 180);
        view.day.draft = Some("2026-12-27".into());
        let second = view.selected(Period::Day, today).unwrap().unwrap();
        comparison.record(second, NaiveTime::MIN, Devices::Pc, 420);
        assert_eq!(comparison.date, Some(date(2026, 12, 27)));
        let mut readings = comparison.readings.iter().flatten();
        let pc = readings.next().unwrap();
        assert_eq!((pc.seconds, pc.previous), (420, None));
        assert!(readings.next().is_none());
    }

    #[test]
    fn compact_picker_fits_without_submitting_or_editing_on_render() {
        use egui::{CentralPanel, Context, Frame, Pos2, RawInput, Rect, Shape};
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut view = ReportDate::default();
        let today = date(2026, 12, 31);
        let area = Rect::from_min_size(Pos2::ZERO, vec2(650., 34.));
        for (period, expected) in [
            (Period::Day, "前一天"),
            (Period::Week, "本周"),
            (Period::Month, "不能指定日期"),
        ] {
            let out = ctx.run(
                RawInput {
                    screen_rect: Some(area),
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        ui.spacing_mut().interact_size.y = 34.;
                        assert!(!view.show(ui, period, today));
                        assert!(ui.min_rect().height() <= area.height() + 1.);
                    });
                },
            );
            assert!(out.shapes.iter().any(|s| {
                matches!(&s.shape, Shape::Text(t) if t.galley.text().contains(expected))
            }));
        }
    }
}
