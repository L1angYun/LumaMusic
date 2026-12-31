use super::*;

pub(super) const CYCLE_NAMES: [&str; 4] = ["列表循环", "单曲循环", "随机播放", "顺序播放"];

/// Keep transport centered on the window while leaving the quality selector
/// and the favorite button outside the seek target, even at 884 logical points.
struct DockLayout {
    cover: Rect,
    controls: Pos2,
    timeline: Rect,
    volume: Rect,
    quality: Option<Rect>,
}

impl DockLayout {
    fn new(face: Rect, selected: bool, qq: bool) -> Self {
        let c = face.center();
        let cover = center(face.left() + 42., c.y, 56., 56.);
        let volume_width = (96. + (face.width() - 860.) * 0.12).clamp(96., 120.);
        let volume = rect(
            face.right() - 88. - volume_width,
            c.y - 13.,
            volume_width,
            26.,
        );
        let quality = qq.then(|| rect(volume.left() - 94., c.y - 15., 78., 30.));
        let limit = quality.unwrap_or(volume).left() - 15. - c.x;
        let half = (face.width() * 0.19).min(254.).min(limit).max(1.);
        Self {
            cover,
            controls: c - vec2(0., if selected { 13. } else { 0. }),
            timeline: center(c.x, face.bottom() - 17., half * 2., 22.),
            volume,
            quality,
        }
    }

    fn text_x(&self) -> f32 {
        self.cover.right() + 13.
    }

    fn text_width(&self, favorite: bool) -> f32 {
        let end = self.timeline.left() - 16. - if favorite { 38. } else { 0. };
        (end - self.text_x()).clamp(1., 340.)
    }

    fn seek_bar(&self, duration: f32) -> Rect {
        // Allocate both clocks from the duration, so the rail stays put at 9:59.
        let reserve = if duration < 600. {
            40.
        } else if duration < 6000. {
            48.
        } else {
            58.
        };
        self.timeline.shrink2(vec2(reserve, 0.))
    }
}

/// The dock floats above the page content with a visible margin on every side
/// of the window. Nothing is reserved for it: rows continue underneath.
pub(crate) fn dock_island(window: Rect) -> Rect {
    let margin = (window.width() * DOCK_MARGIN_RATIO).clamp(DOCK_MARGIN_MIN, DOCK_MARGIN_MAX);
    let width = (window.width() - margin * 2.).min(DOCK_MAX_WIDTH);
    let height = DOCK_HEIGHT;
    Rect::from_min_size(
        pos2(
            window.center().x - width * 0.5,
            window.bottom() - DOCK_BOTTOM_GAP - height,
        ),
        vec2(width, height),
    )
}

/// Colour sampled underneath the glass. It is recorded as an underlay only:
/// the visible page keeps its real content, while the dock picks up a little
/// album colour through the blur.
pub(super) fn dock_ambient(field: Rect, island: Rect, palette: &[[f32; 3]; 4]) -> Mesh {
    let vivid = |c: [f32; 3]| {
        let peak = c[0].max(c[1]).max(c[2]).max(0.05);
        [c[0] / peak * 255., c[1] / peak * 255., c[2] / peak * 255.]
    };
    let w = island.width();
    let center = island.center();
    let glows = [
        (
            pos2(island.left() + w * 0.12, center.y + 8.),
            w * 0.17,
            58.,
            vivid(palette[0]),
            72.,
        ),
        (
            pos2(island.left() + w * 0.45, center.y),
            w * 0.22,
            74.,
            vivid(palette[1]),
            42.,
        ),
        (
            pos2(island.left() + w * 0.88, center.y + 4.),
            w * 0.15,
            58.,
            vivid(palette[2]),
            58.,
        ),
        (
            pos2(island.left() + w * 0.62, island.top() - 6.),
            w * 0.30,
            42.,
            [143., 186., 255.],
            26.,
        ),
    ];
    let cols = ((field.width() / 26.).ceil() as usize).clamp(12, 96);
    let rows = 12;
    let mut mesh = Mesh::default();
    for iy in 0..=rows {
        let y = field.top() + field.height() * iy as f32 / rows as f32;
        for ix in 0..=cols {
            let x = field.left() + field.width() * ix as f32 / cols as f32;
            let mut rgb = [BASE.r() as f32, BASE.g() as f32, BASE.b() as f32];
            for (c, sx, sy, color, amount) in &glows {
                let dx = (x - c.x) / sx;
                let dy = (y - c.y) / sy;
                let falloff = (-0.5 * (dx * dx + dy * dy)).exp() * amount / 255.;
                rgb[0] += color[0] * falloff;
                rgb[1] += color[1] * falloff;
                rgb[2] += color[2] * falloff;
            }
            let color = Color32::from_rgb(
                rgb[0].clamp(0., 255.) as u8,
                rgb[1].clamp(0., 255.) as u8,
                rgb[2].clamp(0., 255.) as u8,
            );
            mesh.colored_vertex(pos2(x, y), color);
        }
    }
    let stride = cols as u32 + 1;
    for iy in 0..rows as u32 {
        for ix in 0..cols as u32 {
            let a = iy * stride + ix;
            let b = a + stride;
            mesh.add_triangle(a, b, a + 1);
            mesh.add_triangle(a + 1, b, b + 1);
        }
    }
    mesh
}

/// Lay out each line once and place the heart after the painted title.
fn track_labels(
    ui: &Ui,
    response: &Response,
    area: Rect,
    title: &str,
    subtitle: &str,
    title_color: Color32,
    subtitle_color: Color32,
) -> Pos2 {
    let width = area.width();
    let y = area.center().y;
    let top = pos2(area.left(), if subtitle.is_empty() { y } else { y - 10.5 });
    let (used, elided) = recording_title(ui, top, title, 15.5, 1, title_color, width);
    let end = top + vec2(used, 0.);
    let hover = response.hover_pos().filter(|p| area.contains(*p));
    if elided && hover.is_some_and(|p| subtitle.is_empty() || p.y <= y) {
        response.clone().on_hover_text(title);
    }
    if !subtitle.is_empty() {
        let sub = LabelLayout::single_line(ui, subtitle, 13., 0, subtitle_color, width);
        if sub.elided() && hover.is_some_and(|p| p.y > y) {
            response.clone().on_hover_text(subtitle);
        }
        sub.paint(
            ui,
            pos2(area.left(), y + 11.5),
            Align2::LEFT_CENTER,
            subtitle_color,
        );
    }
    end
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QueueAction {
    Play,
    Toggle,
    Remove,
}

impl App {
    pub(super) fn position(&self) -> f32 {
        if self.loaded {
            self.engine.position()
        } else {
            self.resume_at
        }
    }
    pub(super) fn duration(&self) -> f32 {
        let d = self.engine.duration();
        if d > 0. {
            d
        } else {
            self.selected_track().map_or(0., |t| t.duration)
        }
    }
    pub(super) fn start_at(&mut self, slot: usize, queue: Vec<usize>) {
        let Some(&i) = queue.get(slot) else { return };
        if i >= self.lib.tracks.len() {
            return;
        }
        self.queue = queue.into_iter().map(QueueId::Local).collect();
        self.back.clear();
        self.back.slot = Some(slot);
        self.select(i);
    }
    pub(super) fn queue_slot(&self) -> Option<usize> {
        let current = self.active_id()?;
        self.back
            .slot
            .filter(|&n| self.queue.get(n) == Some(&current))
            .or_else(|| order::locate(&self.queue, Some(current), 0))
    }
    pub(super) fn occurrence(&self) -> usize {
        self.queue_slot().map_or(0, |n| {
            self.queue[..n]
                .iter()
                .filter(|&&i| Some(i) == self.active_id())
                .count()
        })
    }
    pub(super) fn select(&mut self, i: usize) {
        if i >= self.lib.tracks.len() {
            return;
        }
        let from_qq = self.deck.active();
        self.replace_qq();
        self.sources.cancel_song();
        self.server_queue.pending = None;
        let changed = from_qq || self.current != Some(i) || self.remote.is_some();
        self.current = Some(i);
        self.engine.stop();
        self.remote = None;
        self.server_queue.active = None;
        self.back.slot = self.queue_slot();
        if changed {
            self.load_art(&self.ctx.clone())
        }
        self.play();
    }
    pub(super) fn play(&mut self) {
        if self.deck.active() {
            self.begin_qq(false);
            return;
        }
        if let Some(id) = self.server_queue.active
            && self
                .remote
                .as_ref()
                .is_some_and(|(_, s)| s.reader().error().is_some())
        {
            self.select_queue(id);
            return;
        }
        if self.active_id().is_none()
            && let Some(&id) = self.queue.first()
        {
            self.select_queue(id);
            return;
        }
        let path = self.track().path;
        if path.as_os_str().is_empty() {
            self.pick(false);
            return;
        }
        self.resume_at = 0.;
        self.ledger.reset(0.);
        self.history_index = None;
        self.karaoke = Default::default();
        let result = if let Some((track, stream)) = &self.remote {
            self.engine
                .play_stream(stream.reader(), Some(stream.extension()), track.duration)
        } else {
            self.engine.play(&path)
        };
        match result {
            Ok(()) => {
                self.loaded = true;
                self.dirty = true
            }
            Err(e) => {
                self.loaded = false;
                self.say(e)
            }
        }
    }
    pub(super) fn toggle(&mut self) {
        if self.deck.active() && !self.loaded {
            if self.deck.pending() {
                self.cancel_qq_buffering();
                self.say("已取消缓冲");
            } else {
                self.begin_qq(false);
            }
            return;
        }
        if self.sources.song_pending() {
            self.sources.cancel_song();
            self.server_queue.pending = None;
            self.back.slot = self.queue_slot();
            self.say("已取消缓冲");
            if !self.engine.is_playing() {
                return;
            }
        }
        if !self.loaded {
            let target = self.resume_at;
            self.play();
            if self.loaded && target > 0. {
                self.seek(target)
            }
        } else if self.engine.is_playing() {
            self.engine.pause()
        } else {
            self.engine.resume()
        }
    }
    pub(super) fn seek(&mut self, t: f32) {
        if self.deck.active() && !self.loaded {
            return;
        }
        if self.current.is_none() && self.remote.is_none() && !self.deck.active() {
            return;
        }
        if !t.is_finite() {
            return;
        }
        let duration = self.duration();
        let t = if duration.is_finite() && duration > 0. {
            t.clamp(0., duration)
        } else {
            t.max(0.)
        };
        if !self.loaded {
            self.play();
            if !self.loaded {
                return;
            }
        }
        if let Err(e) = self.engine.seek(t) {
            self.say(e)
        } else {
            self.karaoke.follow_position();
            self.ledger.reset(t)
        }
    }
    pub(super) fn step(&mut self, prev: bool, natural: bool) {
        if natural && self.sources.song_pending() {
            self.loaded = false;
            return;
        }
        if self.deck.active() && self.server_queue.pending.is_none() {
            self.step_qq(prev, natural);
            return;
        }
        let Some(current) = self.server_queue.pending.or_else(|| self.active_id()) else {
            if let Some(&first) = self.queue.first() {
                self.select_queue(first);
            }
            return;
        };
        if let Some(i) = order::step(
            &self.queue,
            current,
            prev,
            self.cycle_mode,
            natural,
            &mut self.back,
        ) {
            self.select_queue(i)
        } else {
            self.engine.stop();
            self.loaded = false;
        }
    }
    pub(super) fn like(&mut self, i: usize) {
        if let Some(t) = self.lib.tracks.get_mut(i) {
            t.favorite = !t.favorite;
            self.catalog_cache.invalidate();
            self.dirty = true;
        }
    }
    pub(super) fn heart(&mut self) {
        if self.deck.active() {
            self.qq_heart();
            return;
        }
        if let Some(i) = self.current {
            self.like(i)
        } else {
            self.say("收藏仅适用于本地曲库")
        }
    }
    pub(super) fn more(&mut self) {
        if self.deck.active() {
            self.deck.options = true;
            return;
        }
        if self.current.is_some() {
            self.menu = self.current
        } else {
            self.say("当前为个人服务器曲目")
        }
    }
    pub(super) fn advance_cycle(&mut self) {
        self.cycle_mode = (self.cycle_mode + 1) % 4;
        let slot = self.queue_slot();
        self.back.clear();
        self.back.slot = slot;
        self.dirty = true;
        self.say(CYCLE_NAMES[self.cycle_mode as usize]);
    }
    pub(super) fn cycle(&mut self, ui: &mut Ui, x: f32, y: f32) {
        let mode = self.cycle_mode as usize;
        let name = CYCLE_NAMES[mode];
        let control = hit(ui, center(x, y, 32., 32.), "dock-cycle");
        let hot = control.hovered() || control.has_focus();
        let pressed = control.is_pointer_button_down_on();
        if hot || pressed {
            ui.painter()
                .circle_filled(pos2(x, y), 16., pale(if pressed { 35 } else { 20 }));
        }
        if control.has_focus() {
            crate::design::focus_ring_circle(ui, pos2(x, y), 16.);
        }
        let tint = if mode != 0 {
            ACC
        } else if hot {
            FG
        } else {
            DIM
        };
        let scale = if pressed && !self.reduced { 0.68 } else { 0.74 };
        super::immersive::cycle_icon(ui, pos2(x, y), scale, mode, tint);
        control.widget_info(|| WidgetInfo::labeled(WidgetType::Button, control.enabled(), name));
        if control.on_hover_text(name).clicked() {
            self.advance_cycle();
        }
    }
    pub(super) fn set_volume(&mut self, v: f32) {
        self.volume = v.clamp(0., 1.);
        self.engine.set_volume(self.volume);
        self.dirty = true;
    }
    pub(super) fn mute(&mut self) {
        if self.volume > 0. {
            self.previous = self.volume;
            self.set_volume(0.)
        } else {
            self.set_volume(self.previous)
        }
    }
    fn dock_volume(&mut self, ui: &mut Ui, r: Rect) {
        let y = r.center().y;
        let icon_id = if self.volume == 0. {
            S::VolumeOff
        } else if self.volume < 0.45 {
            S::VolumeLow
        } else {
            S::VolumeHigh
        };
        if icon(ui, r.left() + 10., y, 19., icon_id, DIM, "静音 / 恢复") {
            self.mute();
        }
        let track = rect(r.left() + 32., y - 12., r.width() - 34., 24.);
        if let Some(v) = slider(ui, track, "vol", self.volume, FG, 3., false) {
            self.set_volume(v);
        }
    }
    pub(super) fn fullscreen(&mut self, ctx: &Context) {
        self.full = !self.full;
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(self.full));
    }
    pub(super) fn shortcuts(&mut self, ctx: &Context) {
        if self.updates.reviewing()
            || self.versions.open()
            || self.relocation.is_some()
            || self.finder.is_some()
            || self.lyric_editor.is_some()
            // Popups handle Escape during layout, after this shortcut pass.
            || Popup::is_any_open(ctx)
            || (self.page == Page::Qq && !self.deep && self.qq.dialog_open())
        {
            return;
        }
        // A held key can outlive the popup that handled the first press.
        // Only seeking and volume adjustment should continue on repeat.
        let key = |wanted| {
            ctx.input(|i| {
                if matches!(
                    wanted,
                    Key::ArrowLeft | Key::ArrowRight | Key::ArrowDown | Key::ArrowUp
                ) {
                    return i.key_pressed(wanted);
                }
                i.events.iter().any(|event| {
                    matches!(event, Event::Key { key, pressed: true, repeat: false, .. }
                        if *key == wanted)
                })
            })
        };
        if key(Key::Escape) {
            if self.library_action_open() {
                self.close_library_action();
            } else if self.queue_open {
                self.queue_open = false
            } else if self.pure {
                self.pure = false;
            } else if self.full {
                self.fullscreen(ctx)
            } else if self.deep {
                self.deep = false
            } else {
                self.query.clear();
            }
            return;
        }
        if key(Key::F11) {
            self.fullscreen(ctx)
        }
        if self.dialog_open() {
            return;
        }
        // A short chord can be released before the next repaint. Use the
        // modifiers carried by the key event instead of the end-of-frame state.
        let shortcut = |wanted| {
            ctx.input(|i| {
                i.events.iter().any(|e| {
                    matches!(e,Event::Key{key,pressed:true,repeat:false,modifiers,..}
                if *key==wanted && modifiers.command && !modifiers.alt)
                })
            })
        };
        if ctx.input(|i| i.modifiers.command)
            || [Key::L, Key::O, Key::J, Key::K].into_iter().any(shortcut)
        {
            if shortcut(Key::L) && !ctx.wants_keyboard_input() && self.capture.is_none() {
                self.overlay.toggle();
                ctx.request_repaint();
            }
            if shortcut(Key::O) {
                self.pick(false)
            }
            if shortcut(Key::J) {
                self.pure = false;
                self.queue_open = !self.queue_open;
                if self.queue_open {
                    // Release the catalog button or editor under the queue.
                    ctx.memory_mut(|m| m.stop_text_input());
                }
            }
            if shortcut(Key::K) {
                self.deep = false;
                self.queue_open = false;
                if self.page == Page::Qq {
                    self.qq.focus_search();
                } else {
                    self.page = Page::Home;
                    ctx.memory_mut(|m| m.request_focus(Id::new("search")));
                }
            }
            return;
        }
        if self.deep
            && self.mode != 0
            && !self.queue_open
            && key(Key::H)
            && !ctx.input(|i| i.modifiers.any())
        {
            self.pure = !self.pure;
            ctx.memory_mut(|m| m.stop_text_input());
            return;
        }
        if ctx.wants_keyboard_input() {
            return;
        }
        if key(Key::Space) {
            self.toggle()
        }
        if key(Key::ArrowLeft) {
            self.seek(self.position() - 5.)
        }
        if key(Key::ArrowRight) {
            self.seek(self.position() + 5.)
        }
        if key(Key::ArrowDown) {
            self.set_volume(self.volume - 0.05)
        }
        if key(Key::ArrowUp) {
            self.set_volume(self.volume + 0.05)
        }
        if key(Key::M) {
            self.mute()
        }
    }
    pub(super) fn queue_view(&mut self, ui: &mut Ui, r: Rect) {
        use crate::timer::Sleep;
        let x = r.left();
        let y = r.top();
        // The QQ header includes a longer title and a count. In the narrow
        // immersive panel, keep the full timer text and drop only the symbol.
        let compact = self.deck.active() && r.width() < 334.;
        let timer_width = if compact {
            64.
        } else if self.timer == Sleep::AfterTrack {
            98.
        } else {
            86.
        };
        let r_timer = rect(r.right() - 42. - timer_width, y + 7., timer_width, 32.);
        if !self.deck.active() {
            label(ui, x + 5., y + 22., "播放队列", 20., 2, FG, 90.);
            label(
                ui,
                x + 96.,
                y + 23.,
                format!("{} 首", self.queue.len()),
                14.,
                1,
                DIM,
                r_timer.left() - x - 104.,
            );
        } else {
            self.qq_queue(ui, r);
        }
        let when = Instant::now();
        let status = match self.timer {
            Sleep::Off => "定时".to_owned(),
            Sleep::AfterTrack => "播完本首".to_owned(),
            _ => clock_text(
                self.timer
                    .remaining(when)
                    .unwrap_or_default()
                    .as_secs_f32()
                    .ceil(),
            ),
        };
        let resp = hit(ui, r_timer, "sleep");
        let active = self.timer != Sleep::Off;
        let hover = resp.hovered() || resp.has_focus();
        let color = if active {
            ACC
        } else if hover {
            FG
        } else {
            DIM
        };
        let pressed = resp.is_pointer_button_down_on();
        let fill = if active {
            ACC.gamma_multiply(if pressed {
                0.28
            } else if hover {
                0.2
            } else {
                0.12
            })
        } else {
            pale(if pressed {
                33
            } else if hover {
                23
            } else {
                13
            })
        };
        ui.painter().rect_filled(r_timer, 16., fill);
        if resp.has_focus() {
            crate::design::focus_ring(ui, r_timer, 16.);
        }
        let time = LabelLayout::single_line(
            ui,
            &status,
            13.,
            1,
            color,
            r_timer.width() - if compact { 8. } else { 32. },
        );
        let mut at = r_timer.center();
        if !compact {
            draw(
                ui,
                at.x - time.width() * 0.5 - 3.,
                at.y,
                16.,
                S::Timer,
                color,
            );
            at.x += 11.;
        }
        time.paint(ui, at, Align2::CENTER_CENTER, color);
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, resp.enabled(), "定时停止"));
        Popup::menu(&resp)
            .align(RectAlign::BOTTOM_END)
            .width(150.)
            .show(|ui| {
                ui.strong("定时停止");
                for (name, choice) in [
                    ("播完本首", Sleep::AfterTrack),
                    ("15 分钟", Sleep::after(when, 15)),
                    ("30 分钟", Sleep::after(when, 30)),
                    ("60 分钟", Sleep::after(when, 60)),
                    ("取消定时", Sleep::Off),
                ] {
                    if ui.selectable_label(self.timer == choice, name).clicked() {
                        self.timer = choice;
                        ui.close();
                    }
                }
            });
        if icon(ui, r.right() - 18., y + 23., 17., S::Close, DIM, "收起队列") {
            self.queue_open = false
        }
        if self.deck.active() {
            return;
        }
        let list = rect(x, y + 54., r.width(), r.height() - 58.);
        if self.queue.is_empty() {
            let c = list.center();
            draw(ui, c.x, c.y - 15., 29., S::Playlist, QUIET);
            txt(
                ui,
                c + vec2(0., 18.),
                Align2::CENTER_CENTER,
                "队列为空",
                15.,
                1,
                DIM,
                list.width(),
            );
            return;
        }
        const ROW: f32 = 56.;
        const GAP: f32 = 2.;
        let current_slot = self.queue_slot();
        ui.scope_builder(UiBuilder::new().max_rect(list), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(list));
            ui.spacing_mut().item_spacing.y = GAP;
            let mut scroll = ScrollArea::vertical()
                .id_salt("queue")
                .auto_shrink([false; 2]);
            // Reveal a newly playing occurrence once. Manual scrolling should
            // never pull the listener back to the current row on each frame.
            let id = ui.make_persistent_id(Id::new("queue"));
            let key = id.with("playing");
            let playing = current_slot.map(|n| (n, self.queue[n]));
            let changed = ui.data_mut(|data| {
                if data.get_temp::<Option<(usize, QueueId)>>(key) == Some(playing) {
                    return false;
                }
                data.insert_temp(key, playing);
                true
            });
            if changed && let Some(n) = current_slot {
                let offset = scroll_area::State::load(ui.ctx(), id).map_or(0., |s| s.offset.y);
                let top = n as f32 * (ROW + GAP);
                if top < offset || top + ROW > offset + list.height() {
                    let end = self.queue.len() as f32 * (ROW + GAP) - GAP;
                    let middle = top - (list.height() - ROW) * 0.5;
                    scroll = scroll.vertical_scroll_offset(middle.min(end - list.height()).max(0.));
                }
            }
            scroll.show_rows(ui, ROW, self.queue.len(), |ui, range| {
                for n in range {
                    let (_, row) = ui.allocate_space(vec2((list.width() - 8.).max(1.), ROW));
                    let i = self.queue[n];
                    match self.queue_row(ui, row, n, Some(n) == current_slot) {
                        Some(QueueAction::Play) => {
                            self.back.slot = Some(n);
                            self.select_queue(i);
                        }
                        Some(QueueAction::Toggle) => {
                            // Keep the decoder position and the selected occurrence.
                            self.toggle();
                            ui.ctx().request_repaint();
                        }
                        Some(QueueAction::Remove) => {
                            self.queue.remove(n);
                            if self.server_queue.pending == Some(i) {
                                self.sources.cancel_song();
                                self.server_queue.pending = None;
                            }
                            self.back.clear();
                            self.back.slot =
                                current_slot.map(|slot| if slot > n { slot - 1 } else { slot });
                            // Keep the listener's scroll position when a
                            // deletion shifts the current occurrence.
                            let playing = self.back.slot.map(|slot| (slot, self.queue[slot]));
                            ui.data_mut(|data| data.insert_temp(key, playing));
                            self.dirty = true;
                            break;
                        }
                        None => {}
                    }
                }
            });
        });
    }

    fn queue_row(&mut self, ui: &mut Ui, row: Rect, n: usize, on: bool) -> Option<QueueAction> {
        let y = row.center().y;
        let i = self.queue[n];
        // During a server handoff the old track can still be current. The dock
        // owns cancellation. Don't cancel or resubmit the transfer from a row.
        let waiting = if on {
            self.sources.song_pending() || self.server_queue.pending.is_some()
        } else {
            self.server_queue.pending == Some(i) && self.back.slot.is_none_or(|slot| slot == n)
        };
        let playing = on && self.engine.is_playing();
        let (action, verb) = if waiting {
            (None, "正在缓冲")
        } else if playing {
            (Some(QueueAction::Toggle), "暂停")
        } else if on {
            let verb = if self.loaded || self.resume_at > 0. {
                "继续播放"
            } else {
                "播放"
            };
            (Some(QueueAction::Toggle), verb)
        } else {
            (Some(QueueAction::Play), "播放")
        };
        let mut body = row;
        if !on {
            body.max.x -= 36.;
        }
        let play = if waiting {
            ui.interact(
                body,
                ui.make_persistent_id(("jump", n)),
                Sense::focusable_noninteractive(),
            )
        } else {
            hit(ui, body, ("jump", n))
        };
        let remove = (!on).then(|| hit(ui, center(row.right() - 18., y, 32., 32.), ("remove", n)));
        let hot = ui.rect_contains_pointer(row)
            || play.has_focus()
            || remove
                .as_ref()
                .is_some_and(|b| b.hovered() || b.has_focus());
        let pressed = play.is_pointer_button_down_on();
        if on || hot || pressed {
            let fill = if on {
                ACC.gamma_multiply(if pressed {
                    0.23
                } else if hot {
                    0.17
                } else {
                    0.12
                })
            } else {
                pale(if pressed { 26 } else { 14 })
            };
            ui.painter().rect_filled(row, 12., fill);
        }
        if play.has_focus() {
            crate::design::focus_ring(ui, row, 12.);
        }

        let thumb = rect(row.left() + 8., y - 19., 38., 38.);
        let remote;
        let track = if let Some(index) = i.local() {
            if index >= self.lib.tracks.len() {
                return None;
            }
            self.thumb(ui, thumb, index);
            &self.lib.tracks[index]
        } else {
            remote = self.queue_track(i)?;
            ui.painter().rect_filled(thumb, 7., pale(14));
            draw(ui, thumb.center().x, y, 21., S::Cloud, DIM);
            &remote
        };
        let hover = play.hovered() || play.has_focus();
        if !on && (waiting || hover) {
            ui.painter()
                .rect_filled(thumb, 6., Color32::from_black_alpha(119));
            if waiting {
                draw(ui, thumb.center().x, y, 18., S::Timer, ACC);
            } else {
                draw(ui, thumb.center().x + 1., y, 18., S::PlayFill, FG);
            }
        }
        let title = if track.title.is_empty() {
            "未命名歌曲"
        } else {
            &track.title
        };
        let artist = if track.artist.is_empty() {
            "未知歌手"
        } else {
            &track.artist
        };
        let duration = track.duration;
        let timed = duration.is_finite() && duration > 0.;
        let tail = if on || !timed {
            41.
        } else if duration >= 600. {
            62.
        } else {
            52.
        };
        track_labels(
            ui,
            &play,
            rect(
                row.left() + 57.,
                row.top(),
                row.width() - 57. - tail,
                row.height(),
            ),
            title,
            artist,
            if on { ACC } else { FG },
            if self.deep { pale(181) } else { DIM },
        );
        play.widget_info(|| {
            WidgetInfo::selected(
                WidgetType::Button,
                play.enabled() && action.is_some(),
                on,
                format!("{verb}，{title}，{artist}"),
            )
        });
        if play
            .hover_pos()
            .is_some_and(|p| thumb.contains(p) || (on && p.x >= row.right() - tail))
        {
            play.clone().on_hover_text(verb);
        }
        if let Some(remove) = remove {
            if hot {
                let focus = remove.hovered() || remove.has_focus();
                if focus {
                    let tint = if remove.is_pointer_button_down_on() {
                        38
                    } else {
                        22
                    };
                    ui.painter()
                        .circle_filled(remove.rect.center(), 14., pale(tint));
                }
                draw(
                    ui,
                    remove.rect.center().x,
                    y,
                    15.,
                    S::Close,
                    if focus { FG } else { DIM },
                );
            } else if timed {
                txt(
                    ui,
                    pos2(row.right() - 12., y),
                    Align2::RIGHT_CENTER,
                    clock_text(duration),
                    12.5,
                    0,
                    DIM,
                    tail - 16.,
                );
            }
            remove.widget_info(|| {
                WidgetInfo::labeled(
                    WidgetType::Button,
                    remove.enabled(),
                    format!("移出队列，{title}"),
                )
            });
            if remove.on_hover_text("移出队列").clicked() {
                return Some(QueueAction::Remove);
            }
        } else {
            let x = row.right() - 21.;
            if waiting {
                draw(ui, x, y, 17., S::Timer, ACC);
            } else if !playing {
                draw(ui, x + 1., y, 18., S::PlayFill, ACC);
            } else if hover || pressed {
                draw(ui, x, y, 18., S::PauseFill, ACC);
            } else if self.volume == 0. {
                draw(ui, x, y, 17., S::VolumeOff, ACC);
            } else {
                // The playing marker needs no additional audio samples or frames.
                for (dx, height) in [(-5., 8.), (0., 14.), (5., 10.)] {
                    ui.painter()
                        .rect_filled(center(x + dx, y, 2.8, height), 1.4, ACC);
                }
            }
        }
        if !play.clicked() {
            return None;
        }
        // A held activation key must not alternate pause and resume.
        if on
            && play.has_focus()
            && ui.input(|input| {
                input.events.iter().any(|event| {
                    matches!(
                        event,
                        Event::Key {
                            key: Key::Enter | Key::Space,
                            pressed: true,
                            repeat: true,
                            ..
                        }
                    )
                })
            })
        {
            return None;
        }
        action
    }

    pub(super) fn dock(
        &mut self,
        ui: &mut Ui,
        window: Rect,
        source: Option<&miuix::backdrop::LayerBackdrop>,
    ) {
        let island = dock_island(window);
        if self.glass
            && let Some(source) = source
        {
            let shape = miuix::glass_effect::GlassShape::new(RADIUS_DOCK);
            let shadow = miuix::glass_effect::GlassShadow {
                color: Color32::from_black_alpha(DOCK_SHADOW_ALPHA),
                offset: vec2(0., DOCK_SHADOW_OFFSET_Y),
                radius: DOCK_SHADOW_RADIUS,
                dispersion: DOCK_SHADOW_DISPERSION,
            };
            miuix::glass_effect::glass_shadow(ui, island, shape, shadow, 1.);
            let mut style = miuix::glass_style::GlassDefaults::style(true);
            style.inner.tint = GLASS_TINT;
            style.inner.tint_strength = DOCK_GLASS_TINT_STRENGTH;
            style.inner.color_mix = DOCK_GLASS_COLOR_MIX;
            style.inner.alpha = DOCK_GLASS_ALPHA;
            // Keep the glass lightly blurred so the page stays readable as it
            // bends through the surface. A wide, deep bevel gives the 82pt
            // dock a real lens-like refraction instead of a flat blur.
            style.blur.small = DOCK_GLASS_BLUR;
            style.edge.pow = DOCK_GLASS_EDGE_POW;
            style.edge.width = DOCK_GLASS_EDGE_WIDTH;
            style.edge.thickness = DOCK_GLASS_EDGE_THICKNESS;
            style.refract.ior = DOCK_GLASS_IOR;
            let images = crate::glass::backdrop_images();
            let glass = &mut self.dock_glass;
            let glass_at = &mut self.dock_glass_at;
            let hold_until = self.dock_glass_hold;
            miuix::glass_effect::GlassEffect::new()
                .shape(shape)
                .style(style)
                .stroke(miuix::glass_effect::EdgeStroke::middle(true))
                .fill(dock_glass_fill())
                .styled_material_with(
                    None::<miuix::glass_effect::GlassMaterial>,
                    move |ui, request| {
                        let now = ui.input(|i| i.time);
                        if let Some(handle) = glass.as_ref() {
                            let wait_until = hold_until.max(*glass_at + DOCK_GLASS_INTERVAL);
                            if now < wait_until {
                                // Reusing the last capture keeps scrolling and
                                // page returns from paying for a software glass
                                // pass on every frame; the capture refreshes
                                // once the page has settled.
                                ui.ctx()
                                    .request_repaint_after(std::time::Duration::from_secs_f64(
                                        (wait_until - now).max(0.001),
                                    ));
                                return Some(handle.id());
                            }
                        }
                        let id = request.texture_with_at_density(
                            ui,
                            source,
                            glass,
                            |id| images.get(&id).map(|image| image.as_ref()),
                            DOCK_GLASS_DENSITY,
                        );
                        if id.is_some() {
                            *glass_at = now;
                        }
                        id
                    },
                )
                .paint(ui, island);
        } else {
            ui.painter().rect(
                island,
                RADIUS_DOCK,
                DOCK_FALLBACK,
                Stroke::new(1_f32, pale(DOCK_FALLBACK_EDGE_ALPHA)),
                StrokeKind::Inside,
            );
        }
        let r = island;
        let selected = self.selected_track().is_some();
        let layout = DockLayout::new(r, selected, self.deck.active());
        self.dock_track(ui, &layout);
        self.dock_transport(ui, layout.controls, selected || !self.queue.is_empty());
        if selected && let Some(target) = self.dock_timeline(ui, &layout) {
            self.seek(target);
            ui.ctx().request_repaint();
        }

        let y = r.center().y;
        if let Some(badge) = layout.quality
            && pill_response(ui, badge, None, self.deck.badge(), false)
                .on_hover_text("切换播放音质")
                .clicked()
        {
            self.deck.options = true;
        }
        self.dock_volume(ui, layout.volume);
        let lyrics = self.overlay.is_open();
        if lyrics {
            ui.painter()
                .circle_filled(pos2(r.right() - 67., y), 16., ACC.gamma_multiply(0.14));
        }
        if icon(
            ui,
            r.right() - 67.,
            y,
            19.,
            S::QuotationMarks,
            if lyrics { ACC } else { DIM },
            if lyrics {
                "收起桌面歌词    Ctrl+L"
            } else {
                "桌面歌词    Ctrl+L"
            },
        ) && self.capture.is_none()
        {
            self.overlay.toggle();
            ui.ctx().request_repaint();
        }
        if icon(
            ui,
            r.right() - 29.,
            y,
            20.,
            S::ZoomInFullScreen,
            DIM,
            "沉浸播放",
        ) {
            self.open_player(false);
        }
    }

    fn dock_track(&mut self, ui: &mut Ui, layout: &DockLayout) {
        let cover = layout.cover;
        let lifting = self.reveal.lift(false, cover, 11.);
        if !lifting {
            self.artwork(ui, cover, 11.);
            ui.painter()
                .rect_stroke(cover, 11., Stroke::new(1_f32, pale(24)), StrokeKind::Inside);
        }
        let can_like = self.current.is_some() || self.deck.active();
        let area = rect(
            layout.text_x(),
            cover.top(),
            layout.text_width(can_like),
            cover.height(),
        );
        let info = hit(ui, cover.union(area), "dock-art");
        if !lifting && (info.hovered() || info.has_focus()) {
            let dim = if info.is_pointer_button_down_on() {
                148
            } else {
                104
            };
            ui.painter()
                .rect_filled(cover, 11., Color32::from_black_alpha(dim));
            draw(
                ui,
                cover.center().x,
                cover.center().y,
                22.,
                S::ExpandLess,
                FG,
            );
            if info.has_focus() {
                crate::design::focus_ring(ui, cover, 13.);
            }
        }
        if info.hover_pos().is_some_and(|p| cover.contains(p)) {
            info.clone().on_hover_text("打开沉浸播放");
        }
        info.widget_info(|| {
            WidgetInfo::labeled(WidgetType::Button, info.enabled(), "打开沉浸播放")
        });
        if info.clicked() {
            self.open_player(false);
        }

        let track = self.selected_track();
        let pending = self
            .server_queue
            .pending
            .and_then(|id| self.queue_track(id));
        let buffering = pending.is_some() || self.deck.pending();
        let title = match track.or(pending.as_ref()) {
            Some(t) if !t.title.is_empty() => &t.title,
            Some(_) => "未命名歌曲",
            None => "尚未选择歌曲",
        };
        let message;
        let description = match (track, &pending) {
            (Some(_), Some(next)) => {
                message = format!("缓冲中  ·  {}", next.title);
                &message
            }
            (None, Some(_)) => "正在缓冲…",
            (Some(t), _) if self.deck.active() => {
                message = self.deck.subtitle(&t.artist);
                &message
            }
            (Some(t), _) => &t.artist,
            (None, None) => "",
        };
        let end = track_labels(
            ui,
            &info,
            area,
            title,
            description,
            if track.is_some() || buffering {
                FG
            } else {
                DIM
            },
            if buffering { ACC } else { DIM },
        );
        let favorite = track.is_some_and(|t| t.favorite);
        if can_like
            && icon(
                ui,
                end.x + 21.,
                end.y,
                18.,
                if favorite {
                    S::FavoritesFill
                } else {
                    S::Favorites
                },
                if favorite { HEART } else { DIM },
                if favorite {
                    "取消喜欢"
                } else {
                    "喜欢当前歌曲"
                },
            )
        {
            self.heart();
        }
    }

    fn dock_timeline(&self, ui: &mut Ui, layout: &DockLayout) -> Option<f32> {
        let duration = self.duration();
        let known = duration.is_finite() && duration > 0.;
        let mut at = self.position().max(0.);
        if known {
            at = at.min(duration);
        }
        let rail = layout.seek_bar(duration);
        if !rail.is_positive() {
            return None;
        }
        let y = rail.center().y;
        let cursor = if known && (!self.deck.active() || self.loaded) {
            slider(ui, rail, "dock-progress", at / duration, ACC, 3.5, false)
        } else {
            ui.painter()
                .rect_filled(center(rail.center().x, y, rail.width(), 3.5), 2., pale(40));
            None
        };
        // The elapsed clock previews the pointer while the decoder keeps playing.
        let preview = cursor.map(|value| value * duration);
        if let Some(seconds) = preview {
            at = seconds;
        }
        let width = rail.left() - layout.timeline.left() - 9.;
        txt(
            ui,
            pos2(rail.left() - 9., y),
            Align2::RIGHT_CENTER,
            clock_text(at),
            12.5,
            1,
            if cursor.is_some() { ACC } else { DIM },
            width,
        );
        label(
            ui,
            rail.right() + 9.,
            y,
            if known {
                clock_text(duration)
            } else {
                "--:--".to_owned()
            },
            12.5,
            0,
            DIM,
            width,
        );
        preview.filter(|_| {
            !ui.ctx()
                .is_being_dragged(ui.make_persistent_id("dock-progress"))
        })
    }

    fn dock_skip(&mut self, ui: &mut Ui, c: Pos2, prev: bool, enabled: bool) {
        let (symbol, name) = if prev {
            (S::SkipPreviousFill, "上一首")
        } else {
            (S::SkipNextFill, "下一首")
        };
        if !enabled {
            draw(ui, c.x, c.y, 23., symbol, QUIET.gamma_multiply(0.58));
        } else if icon(ui, c.x, c.y, 23., symbol, FG, name) {
            self.step(prev, false);
        }
    }

    fn dock_transport(&mut self, ui: &mut Ui, c: Pos2, can_step: bool) {
        self.cycle(ui, c.x - 100., c.y);
        self.dock_skip(ui, c - vec2(51., 0.), true, can_step);
        let play = hit(ui, center(c.x, c.y, 46., 46.), "dock-play");
        let pressed = play.is_pointer_button_down_on();
        let radius = if self.reduced {
            20.
        } else {
            let hover =
                ui.ctx()
                    .animate_bool_with_time(play.id.with("hover"), play.hovered(), 0.12);
            let down = ui
                .ctx()
                .animate_bool_with_time(play.id.with("down"), pressed, 0.075);
            20. + hover - 2.25 * down
        };
        let fill = if pressed {
            ACC
        } else if play.hovered() {
            WHITE
        } else {
            FG
        };
        if self.glass {
            ui.painter().circle_filled(
                c + vec2(0., 1.5),
                radius + 0.7,
                Color32::from_black_alpha(48),
            );
        }
        ui.painter().circle_filled(c, radius, fill);
        if play.has_focus() {
            crate::design::focus_ring_circle(ui, c, radius);
        }
        let cancel = (self.deck.pending() && !self.loaded) || self.sources.song_pending();
        let (symbol, offset, tip) = if cancel {
            (S::Close, 0., "取消缓冲    Space")
        } else if self.engine.is_playing() {
            (S::PauseFill, 0., "暂停    Space")
        } else if can_step {
            (S::PlayFill, 1., "播放    Space")
        } else {
            (S::PlayFill, 1., "选择音乐文件    Space")
        };
        draw(
            ui,
            c.x + offset,
            c.y,
            if cancel { 18. } else { 22. },
            symbol,
            BASE,
        );
        play.widget_info(|| WidgetInfo::labeled(WidgetType::Button, play.enabled(), tip));
        if play.on_hover_text(tip).clicked() {
            self.toggle()
        }
        self.dock_skip(ui, c + vec2(51., 0.), false, can_step);
        let x = c.x + 100.;
        if self.queue_open {
            ui.painter()
                .circle_filled(pos2(x, c.y), 16., ACC.gamma_multiply(0.14));
        }
        if icon(
            ui,
            x,
            c.y,
            20.,
            S::Playlist,
            if self.queue_open { ACC } else { DIM },
            if self.queue_open {
                "收起队列    Ctrl+J"
            } else {
                "播放队列    Ctrl+J"
            },
        ) {
            self.queue_open = !self.queue_open;
            if self.queue_open {
                ui.memory_mut(|m| m.stop_text_input());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dock_reserves_track_and_utility_targets_for_every_clock_size() {
        for width in [884., 960., 1030., 1230., 1920.] {
            let face = rect(12., 508., width - 24., 82.);
            for qq in [false, true] {
                let dock = DockLayout::new(face, true, qq);
                assert_eq!(dock.controls.x, face.center().x);
                assert!(dock.controls.y + 23. < dock.timeline.top());
                assert!(dock.text_width(true) >= 128.);
                let heart_right = dock.text_x() + dock.text_width(true) + 21. + 15.;
                assert!(heart_right + 12. <= dock.timeline.left());
                let tools = dock.quality.unwrap_or(dock.volume);
                assert!(dock.timeline.right() + 14. <= tools.left());
                if qq {
                    assert!(tools.right() + 10. < dock.volume.left());
                }
                for duration in [148., 600., 6000., 86400.] {
                    let rail = dock.seek_bar(duration);
                    assert!(rail.width() >= 154.);
                    assert!(rail.bottom() < face.bottom());
                }
            }
            let empty = DockLayout::new(face, false, false);
            assert_eq!(empty.controls, face.center());
        }
    }

    fn sample() -> App {
        let ctx = Context::default();
        let mut fonts = FontDefinitions::default();
        let fallback = fonts.families[&FontFamily::Proportional].clone();
        for name in ["Bold", "Medium"] {
            fonts
                .families
                .insert(FontFamily::Name(name.into()), fallback.clone());
        }
        ctx.set_fonts(fonts);
        App::with_state(
            &ctx,
            visuals::Visuals::default(),
            Library::default(),
            &[],
            Some(Capture::new(PathBuf::new(), 0, 1, false)),
        )
    }

    #[test]
    fn compact_dock_keeps_both_clocks_and_omits_them_until_a_track_is_selected() {
        let mut app = sample();
        let labels = |app: &mut App| {
            let r = rect(0., 0., 884., 600.);
            let out = app.ctx.clone().run(
                RawInput {
                    screen_rect: Some(r),
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default()
                        .frame(Frame::NONE)
                        .show(ctx, |ui| app.dock(ui, r, None));
                },
            );
            out.shapes
                .into_iter()
                .filter_map(|s| {
                    if let Shape::Text(text) = s.shape {
                        Some((text.galley.text().to_owned(), text.galley.elided))
                    } else {
                        None
                    }
                })
                .collect::<std::collections::HashMap<_, _>>()
        };
        let empty = labels(&mut app);
        assert!(empty.contains_key("尚未选择歌曲"));
        assert!(!empty.contains_key("0:00"));
        let long = "A very long track title ".repeat(10);
        app.deck.track = Some(Track {
            title: long.clone(),
            duration: 600.,
            ..Default::default()
        });
        app.resume_at = 599.;
        let active = labels(&mut app);
        assert!(active[&long]);
        assert!(!active["9:59"] && !active["10:00"]);
        assert!(active.contains_key("音质"));
    }

    #[test]
    fn dock_scrub_previews_time_but_only_commits_on_release() {
        let mut app = sample();
        app.lib.tracks.push(Track {
            duration: 121.,
            ..Default::default()
        });
        app.current = Some(0);
        let face = rect(12., 4., 860., 82.);
        let layout = DockLayout::new(face, true, false);
        let rail = layout.seek_bar(121.);
        let start = rail.left_center() + vec2(6., 0.);
        let end = rail.center();
        let press = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let frame = |events| {
            let mut commit = None;
            let out = app.ctx.run(
                RawInput {
                    screen_rect: Some(rect(0., 0., 884., 96.)),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        commit = app.dock_timeline(ui, &layout).or(commit);
                    });
                },
            );
            let preview = out
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, Shape::Text(text) if text.galley.text() == "1:00"));
            (commit, preview)
        };
        assert_eq!(frame(vec![]), (None, false));
        frame(vec![Event::PointerMoved(start), press(start, true)]);
        assert_eq!(frame(vec![Event::PointerMoved(end)]), (None, true));
        let (commit, _) = frame(vec![press(end, false)]);
        assert!((commit.unwrap() - 60.5).abs() < 0.01);
        assert_eq!(frame(vec![]), (None, false));
    }

    fn activate_queue_row(app: &mut App, n: usize, key: Option<Key>) -> Option<QueueAction> {
        let row = rect(4., 4., 320., 56.);
        let on = app.queue_slot() == Some(n);
        let mut frame = |events| {
            let mut action = None;
            let _ = app.ctx.clone().run(
                RawInput {
                    screen_rect: Some(rect(0., 0., 336., 66.)),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        if key.is_some() {
                            let id = ui.make_persistent_id(("jump", n));
                            ui.memory_mut(|m| m.request_focus(id));
                        }
                        action = app.queue_row(ui, row, n, on).or(action);
                    });
                },
            );
            action
        };
        let _ = frame(vec![]);
        if let Some(key) = key {
            let press = |pressed, repeat| Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat,
                modifiers: Modifiers::NONE,
            };
            let action = frame(vec![press(true, false)]);
            assert_eq!(frame(vec![press(true, true)]), None);
            let _ = frame(vec![press(false, false)]);
            action
        } else {
            let pos = if on {
                row.right_center() - vec2(21., 0.)
            } else {
                row.center()
            };
            let click = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            frame(vec![Event::PointerMoved(pos), click(true), click(false)])
        }
    }

    #[test]
    fn current_queue_row_toggles_while_another_occurrence_still_selects() {
        let mut app = sample();
        app.lib.tracks.push(Track::default());
        app.thumbs.insert(PathBuf::new(), None);
        app.current = Some(0);
        app.resume_at = 57.;
        app.queue = vec![QueueId::Local(0); 2];
        app.back.slot = Some(1);
        for key in [None, Some(Key::Enter), Some(Key::Space)] {
            assert_eq!(
                activate_queue_row(&mut app, 1, key),
                Some(QueueAction::Toggle)
            );
        }
        assert_eq!(
            activate_queue_row(&mut app, 0, None),
            Some(QueueAction::Play)
        );
        assert_eq!(app.queue_slot(), Some(1));
        assert_eq!(app.position(), 57.);
    }

    #[test]
    fn queue_activation_leaves_a_pending_server_handoff_alone() {
        let mut app = sample();
        app.lib.tracks.push(Track::default());
        app.thumbs.insert(PathBuf::new(), None);
        app.current = Some(0);
        let pending = QueueId::Server(1);
        app.queue = vec![QueueId::Local(0), pending];
        app.back.slot = Some(1);
        app.server_queue.pending = Some(pending);
        for key in [None, Some(Key::Enter), Some(Key::Space)] {
            assert_eq!(activate_queue_row(&mut app, 0, key), None);
        }
        assert_eq!(app.server_queue.pending, Some(pending));
        assert_eq!(app.back.slot, Some(1));
    }

    #[test]
    fn queue_reveals_the_selected_duplicate_and_removal_keeps_that_occurrence() {
        let mut app = sample();
        app.lib.tracks = (0..100)
            .map(|i| Track {
                title: format!("Row{i}"),
                duration: 148.,
                ..Default::default()
            })
            .collect();
        app.thumbs.insert(PathBuf::new(), None);
        app.current = Some(0);
        app.queue = (0..100).chain([0]).map(QueueId::Local).collect();
        app.back.slot = Some(100);
        let area = rect(0., 0., 336., 270.);
        let frame = |app: &mut App, events| {
            app.ctx.clone().run(
                RawInput {
                    screen_rect: Some(area),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default()
                        .frame(Frame::NONE)
                        .show(ctx, |ui| app.queue_view(ui, area));
                },
            )
        };
        let out = frame(&mut app, vec![]);
        let mut titles = std::collections::HashMap::new();
        for s in out.shapes {
            if let Shape::Text(text) = s.shape
                && text.galley.text().starts_with("Row")
            {
                titles.insert(
                    text.galley.text().to_owned(),
                    text.visual_bounding_rect().center(),
                );
            }
        }
        assert!(titles.len() <= 6 && titles.contains_key("Row0"));
        let pos = pos2(area.right() - 26., titles["Row99"].y + 10.5);
        let press = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let _ = frame(
            &mut app,
            vec![Event::PointerMoved(pos), press(true), press(false)],
        );
        assert_eq!(app.queue.len(), 100);
        assert_eq!(app.queue_slot(), Some(99));
        assert_eq!(app.occurrence(), 1);
    }
}
