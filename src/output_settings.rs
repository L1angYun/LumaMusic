//! The audio worker owns device discovery and switching. Store a choice only
//! after it succeeds, and keep lyric calibration tied to the physical output.
use super::*;
use appearance::controls_width;
use audio::OutputStatus;
use serde_json::{Value, json};

const DEVICE: &str = "output_device";
const OFFSETS: &str = "output_lyric_offsets_ms";
const LIMIT: i32 = 2000;
const STEP: i32 = 50;
const FOLLOW: &str = "跟随系统默认";

#[derive(Default)]
pub(super) struct OutputSettings {
    restored: bool,
    // Some(None) is an explicit request to return to system routing.
    pending: Option<Option<String>>,
}

impl OutputSettings {
    fn restore_once(&mut self, settings: &Value) -> Option<String> {
        if std::mem::replace(&mut self.restored, true) {
            return None;
        }
        settings[DEVICE]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }

    fn finish(&mut self, status: &OutputStatus, settings: &mut Value) -> bool {
        if status.switching {
            return false;
        }
        let Some(target) = self.pending.take() else {
            return false;
        };
        if status.error.is_some() || target != status.selected || target != status.requested {
            return false;
        }
        let choice = json!(target);
        if settings.get(DEVICE) == Some(&choice) {
            return false;
        }
        ensure_object(settings);
        settings[DEVICE] = choice;
        true
    }
}

fn ensure_object(value: &mut Value) {
    if !value.is_object() {
        *value = json!({});
    }
}

fn quantize(raw: i64) -> i32 {
    let value = raw.clamp(-i64::from(LIMIT), i64::from(LIMIT)) as i32;
    value.signum() * ((value.abs() + STEP / 2) / STEP) * STEP
}

fn offset_ms(settings: &Value, key: &str) -> i32 {
    quantize(settings[OFFSETS][key].as_i64().unwrap_or_default())
}

fn set_offset(settings: &mut Value, key: &str, ms: i32) -> bool {
    let ms = quantize(i64::from(ms));
    if ms == 0 {
        return settings
            .get_mut(OFFSETS)
            .and_then(Value::as_object_mut)
            .and_then(|map| map.remove(key))
            .is_some();
    }
    if settings[OFFSETS][key].as_i64() == Some(i64::from(ms)) {
        return false;
    }
    ensure_object(settings);
    ensure_object(&mut settings[OFFSETS]);
    settings[OFFSETS][key] = json!(ms);
    true
}

impl App {
    /// Positive seconds delay lyrics. Track-specific corrections stay intact.
    pub(super) fn device_offset(&self) -> f32 {
        if self.lib.settings[OFFSETS]
            .as_object()
            .is_none_or(|m| m.is_empty())
        {
            return 0.;
        }
        offset_ms(&self.lib.settings, &self.engine.output_key()) as f32 / 1000.
    }

    fn request_output(&mut self, id: Option<String>) {
        self.output.pending = Some(id.clone());
        self.engine.select_output(id);
        self.ctx.request_repaint();
    }

    pub(super) fn poll_output(&mut self) {
        if let Some(id) = self.output.restore_once(&self.lib.settings) {
            self.request_output(Some(id));
        }
        if self.output.pending.is_some() {
            let status = self.engine.outputs();
            self.dirty |= self.output.finish(&status, &mut self.lib.settings);
            if status.switching {
                self.ctx.request_repaint_after(Duration::from_millis(75));
            }
        }
    }

    pub(super) fn output_rows(&mut self, ui: &mut Ui, device: Rect, offset: Rect) {
        let status = self.engine.outputs();
        if status.refreshing || status.switching {
            ui.ctx().request_repaint_after(Duration::from_millis(75));
        }
        match device_row(ui, device, &status) {
            Some(Action::Select(id)) => self.request_output(id),
            Some(Action::Refresh) => {
                self.engine.refresh_outputs();
                ui.ctx().request_repaint();
            }
            None => {}
        }

        // Draw label and slider from one snapshot. A hot-plug between frames
        // must not carry an in-progress drag over to a different endpoint.
        let key = endpoint(&status);
        let enabled = self.output.pending.is_none() && !status.switching && key.is_some();
        let key = key.unwrap_or("default");
        let ms = offset_ms(&self.lib.settings, key);
        let edited = offset_row(ui, offset, key, ms, enabled, self.reduced);
        if enabled && edited != ms {
            self.dirty |= set_offset(&mut self.lib.settings, key, edited);
        }
    }
}

fn endpoint(status: &OutputStatus) -> Option<&str> {
    status
        .active
        .as_deref()
        .or(status.selected.as_deref())
        .or(status.default.as_deref())
}

fn device_name<'a>(status: &'a OutputStatus, id: &str) -> Option<&'a str> {
    status
        .devices
        .iter()
        .find(|device| device.id == id)
        .map(|device| device.name.as_str())
}

fn mode_label(status: &OutputStatus, id: Option<&str>) -> String {
    match id {
        None => FOLLOW.into(),
        Some(id) => match device_name(status, id) {
            Some(name) => format!("固定 · {}", name.replace(['\r', '\n', '\t'], " ")),
            None => "指定设备未连接".into(),
        },
    }
}

enum Action {
    Select(Option<String>),
    Refresh,
}

fn device_row(ui: &mut Ui, row: Rect, status: &OutputStatus) -> Option<Action> {
    let desired = if status.switching {
        &status.requested
    } else {
        &status.selected
    };
    let selection = mode_label(status, desired.as_deref());
    let actual = endpoint(status).and_then(|id| device_name(status, id));
    let retry = !status.switching
        && (status.error.is_some()
            || status.requested != status.selected
            || (status.selected.is_some() && actual.is_none()));
    let description = if status.switching {
        "正在切换输出设备…".to_owned()
    } else if status.refreshing {
        "正在查找设备…".to_owned()
    } else if retry {
        // A scan can fail even when the original route is still selected.
        match actual {
            Some(name) if status.requested != status.selected => {
                format!("切换失败，仍在使用 {name}")
            }
            _ => status
                .error
                .clone()
                .unwrap_or_else(|| "设备不可用，请重试".into()),
        }
    } else if let Some(name) = actual {
        format!("当前 · {name}")
    } else if status.devices.is_empty() {
        "未找到设备，请连接后刷新".into()
    } else {
        "无默认设备，请手动选择".into()
    };
    let width = controls_width(row);
    let x = row.right() - width;
    let y = row.center().y;
    appearance::caption(ui, row, "播放设备", &description, width);
    let tip = if let Some(error) = &status.error {
        format!(
            "{error}\n重试目标 · {}",
            mode_label(status, status.requested.as_deref())
        )
    } else {
        format!("{description}\n仅更改 Luma Music 的输出设备")
    };
    ui.interact(
        rect(row.left(), row.top(), x - row.left() - 12., row.height()),
        ui.make_persistent_id("output-description"),
        Sense::hover(),
    )
    .on_hover_text(tip);

    let mut action = None;
    let combo_width = width - 86. - if retry { 68. } else { 0. };
    let trigger_rect = rect(x, y - 17., combo_width, 34.);
    let mut picker = ui.new_child(
        UiBuilder::new()
            .id_salt("settings-output-picker")
            .max_rect(trigger_rect),
    );
    if status.switching {
        picker.disable();
        picker.set_opacity(0.55);
    }
    let button = hit(&mut picker, trigger_rect, "output-device");
    let popup = Popup::menu(&button)
        .align(RectAlign::BOTTOM_START)
        .width(combo_width.max(264.));
    let open = popup.is_open();
    let hot = button.hovered() || button.has_focus() || open;
    let pressed = button.is_pointer_button_down_on();
    let bg = if pressed || open {
        CONTROL_ACTIVE
    } else if hot {
        CONTROL_HOVER
    } else {
        CONTROL
    };
    let border = if open || button.has_focus() {
        ACC.gamma_multiply(0.75)
    } else if hot {
        pale(34)
    } else {
        pale(18)
    };
    picker.painter().rect(
        trigger_rect,
        RADIUS_ROW,
        bg,
        Stroke::new(1_f32, border),
        StrokeKind::Inside,
    );
    if button.has_focus() {
        focus_ring(&picker, trigger_rect, RADIUS_ROW);
    }
    label(
        &picker,
        trigger_rect.left() + 12.,
        y,
        &selection,
        TYPE_UI,
        WEIGHT_MEDIUM,
        FG,
        (combo_width - 36.).max(8.),
    );
    draw(
        &picker,
        trigger_rect.right() - 16.,
        y,
        15.,
        if open { S::CollapseList } else { S::ExpandList },
        if hot { FG } else { DIM },
    );
    button.widget_info(|| {
        WidgetInfo::labeled(
            WidgetType::ComboBox,
            button.enabled(),
            format!("播放设备，{selection}"),
        )
    });
    button.clone().on_hover_text(&selection);
    popup.show(|ui| {
        let w = (combo_width - 8.).max(252.);
        ui.set_width(w);
        ui.spacing_mut().item_spacing.y = 2.;
        ScrollArea::vertical()
            .id_salt("output-device-list")
            .max_height(216.)
            .show(ui, |ui| {
                let mut option = |id: Option<&str>, text: &str| {
                    let clean = text.replace(['\n', '\r', '\t'], " ");
                    let selected = desired.as_deref() == id;
                    let resp = menu_item(ui, w, None, &clean, selected, false);
                    if resp.clicked() {
                        // Re-selecting default also reopens a changed OS endpoint.
                        action = Some(Action::Select(id.map(str::to_owned)));
                        ui.close();
                    }
                };
                option(None, FOLLOW);
                for device in &status.devices {
                    option(Some(&device.id), &device.name);
                }
            });
    });

    let mut actions = ui.new_child(UiBuilder::new().id_salt("output-actions").max_rect(row));
    if status.refreshing || status.switching {
        actions.disable();
        actions.set_opacity(0.5);
    }
    if pill_response(
        &mut actions,
        center(x + combo_width + 47., y, 78., 34.),
        Some(S::Refresh),
        "刷新",
        false,
    )
    .on_hover_text("重新查找播放设备")
    .clicked()
    {
        action = Some(Action::Refresh);
    }
    if retry
        && pill_response(
            &mut actions,
            center(row.right() - 30., y, 60., 34.),
            None,
            "重试",
            false,
        )
        .on_hover_text(format!(
            "重试 · {}",
            mode_label(status, status.requested.as_deref())
        ))
        .clicked()
    {
        action = Some(Action::Select(status.requested.clone()));
    }
    action
}

fn offset_label(ms: i32) -> String {
    match ms.cmp(&0) {
        std::cmp::Ordering::Less => format!("此设备 · 提前 {} 毫秒", ms.abs()),
        std::cmp::Ordering::Equal => "此设备 · 0 毫秒".into(),
        std::cmp::Ordering::Greater => format!("此设备 · 延后 {ms} 毫秒"),
    }
}

fn offset_row(ui: &mut Ui, row: Rect, key: &str, ms: i32, enabled: bool, reduced: bool) -> i32 {
    let width = controls_width(row);
    let x = row.right() - width;
    let y = row.center().y;
    let mut controls = ui.new_child(
        UiBuilder::new()
            .id_salt(("output-offset", key))
            .max_rect(row),
    );
    if reduced {
        controls.style_mut().animation_time = 0.;
    }
    if !enabled {
        controls.disable();
        controls.set_opacity(0.5);
    }
    let mut value = ms as f32;
    let track_width = width - 184.;
    let slider = controls.place(
        center(x + 58. + track_width / 2., y, track_width, 26.),
        miuix::Slider::new(&mut value, -(LIMIT as f32)..=LIMIT as f32)
            .width(track_width)
            .colors(appearance::slider_colors(ui))
            .thickness(20.)
            .steps((LIMIT * 2 / STEP - 1) as u16)
            .key_points(&[0.])
            .show_key_points(true),
    );
    slider.widget_info(|| {
        WidgetInfo::slider(
            slider.enabled(),
            f64::from(value),
            "此设备的歌词时间补偿（毫秒）",
        )
    });
    slider.on_hover_text("向左提前，向右延后。每次 50 毫秒，最多 2 秒。仅影响此设备上的歌词显示。");
    let mut edited = value.round() as i32;
    if pill_response(
        &mut controls,
        center(x + 25., y, 50., 32.),
        None,
        "提前",
        false,
    )
    .on_hover_text("歌词提前 50 毫秒")
    .clicked()
    {
        edited -= STEP;
    }
    if pill_response(
        &mut controls,
        center(row.right() - 93., y, 50., 32.),
        None,
        "延后",
        false,
    )
    .on_hover_text("歌词延后 50 毫秒")
    .clicked()
    {
        edited += STEP;
    }
    if pill_response(
        &mut controls,
        center(row.right() - 30., y, 60., 32.),
        None,
        "重置",
        false,
    )
    .on_hover_text("仅将此设备的歌词时间补偿恢复为 0")
    .clicked()
    {
        edited = 0;
    }
    let edited = quantize(i64::from(edited));
    let description = if enabled {
        offset_label(edited)
    } else {
        "等待输出设备就绪".into()
    };
    appearance::caption(ui, row, "歌词时间补偿", &description, width);
    edited
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_once_and_commit_only_confirmed_routes() {
        let mut settings = json!({"output_device": "speaker", "volume": 0.65});
        let mut prefs = OutputSettings::default();
        assert_eq!(prefs.restore_once(&settings).as_deref(), Some("speaker"));
        assert_eq!(prefs.restore_once(&settings), None);
        let mut status = OutputStatus {
            selected: Some("speaker".into()),
            requested: Some("headphones".into()),
            switching: true,
            ..Default::default()
        };
        prefs.pending = Some(status.requested.clone());
        assert!(!prefs.finish(&status, &mut settings));
        assert!(prefs.pending.is_some());
        status.switching = false;
        status.error = Some("设备不可用".into());
        assert!(!prefs.finish(&status, &mut settings));
        assert!(prefs.pending.is_none());
        assert_eq!(settings[DEVICE], "speaker");

        // A late result for an earlier request must not replace this choice.
        prefs.pending = Some(None);
        status.error = None;
        status.selected = status.requested.clone();
        assert!(!prefs.finish(&status, &mut settings));
        assert_eq!(settings[DEVICE], "speaker");
        prefs.pending = Some(status.requested.clone());
        assert!(prefs.finish(&status, &mut settings));
        assert_eq!(settings[DEVICE], "headphones");
        status.requested = None;
        status.selected = None;
        prefs.pending = Some(None);
        assert!(prefs.finish(&status, &mut settings));
        assert_eq!(settings, json!({"output_device": null, "volume": 0.65}));
        assert_eq!(OutputSettings::default().restore_once(&settings), None);
    }

    #[test]
    fn calibration_round_trip_uses_the_current_endpoint_and_resets_only_it() {
        let mut settings = json!({"output_device": null, "volume": 0.5});
        let mut status = OutputStatus {
            default: Some("speaker".into()),
            active: Some("usb:1/2".into()),
            ..Default::default()
        };
        assert!(set_offset(&mut settings, "speaker", -100));
        assert!(set_offset(&mut settings, "usb:1/2", 150));
        assert!(!set_offset(&mut settings, "usb:1/2", 150));
        let mut saved: Value = serde_json::from_str(&settings.to_string()).unwrap();
        assert_eq!(offset_ms(&saved, endpoint(&status).unwrap()), 150);
        status.active = None;
        assert_eq!(offset_ms(&saved, endpoint(&status).unwrap()), -100);
        status.selected = Some("usb:1/2".into());
        assert!(set_offset(&mut saved, endpoint(&status).unwrap(), 0));
        assert!(!set_offset(&mut saved, "usb:1/2", 0));
        assert_eq!(
            saved,
            json!({
                "output_device": null, "volume": 0.5, "output_lyric_offsets_ms": { "speaker": -100 }
            })
        );
    }

    #[test]
    fn bad_or_legacy_preferences_are_read_safely_without_rewriting_them() {
        for mut settings in [
            Value::Null,
            json!(42),
            json!({"output_device": 3}),
            json!({"output_lyric_offsets_ms": "invalid"}),
        ] {
            let original = settings.clone();
            assert_eq!(OutputSettings::default().restore_once(&settings), None);
            assert_eq!(offset_ms(&settings, "device"), 0);
            assert!(!set_offset(&mut settings, "device", 0));
            assert_eq!(settings, original);
            assert!(set_offset(&mut settings, "device", -50));
            assert_eq!(offset_ms(&settings, "device"), -50);
        }
        for (given, expected) in [
            (i64::MIN, -2000),
            (-1975, -2000),
            (-25, -50),
            (-24, 0),
            (24, 0),
            (25, 50),
            (75, 100),
            (1999, 2000),
            (i64::MAX, 2000),
        ] {
            assert_eq!(quantize(given), expected);
        }
        assert!(offset_label(-50).contains("提前 50"));
        assert!(offset_label(50).contains("延后 50"));
    }

    #[test]
    fn compact_settings_keep_retry_refresh_and_both_nudges_clickable() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let status = OutputStatus {
            devices: vec![audio::OutputInfo {
                id: "speaker".into(),
                name: "很长的设备名".repeat(30),
            }],
            selected: Some("speaker".into()),
            requested: Some("usb".into()),
            error: Some("切换失败".into()),
            ..Default::default()
        };
        let device = rect(222., 152., 590., 66.);
        let offset = device.translate(vec2(0., 66.));
        let frame = |events, ms| {
            let mut action = None;
            let mut value = ms;
            let _ = ctx.run(
                RawInput {
                    screen_rect: Some(rect(0., 0., 884., 600.)),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        action = device_row(ui, device, &status);
                        value = offset_row(ui, offset, "speaker", ms, true, true);
                    });
                },
            );
            (action, value)
        };
        let click = |pos| {
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            vec![Event::PointerMoved(pos), button(true), button(false)]
        };
        frame(vec![], 0);
        let retry = click(device.right_center() - vec2(30., 0.));
        assert!(matches!(frame(retry, 0).0, Some(Action::Select(Some(id))) if id == "usb"));
        let refresh = click(device.right_center() - vec2(107., 0.));
        assert!(matches!(frame(refresh, 0).0, Some(Action::Refresh)));
        let earlier = offset.right_center() - vec2(controls_width(offset) - 25., 0.);
        let later = offset.right_center() - vec2(93., 0.);
        assert_eq!(frame(click(earlier), 0).1, -50);
        assert_eq!(frame(click(earlier), -2000).1, -2000);
        assert_eq!(frame(click(later), 0).1, 50);
        assert_eq!(frame(click(later), 2000).1, 2000);
        assert_eq!(
            frame(click(offset.right_center() - vec2(30., 0.)), 250).1,
            0
        );
    }
}
