use super::*;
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
        if d > 0. { d } else { self.track().duration }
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
    pub(super) fn cycle(&mut self, ui: &mut Ui, x: f32, y: f32) {
        let i = self.cycle_mode as usize;
        let name = ["列表循环", "单曲循环", "随机播放", "顺序播放"][i];
        let ico = [S::Refresh, S::Refresh, S::SwapVertical, S::OrderedList][i];
        if icon(ui, x, y, 19., ico, if i == 0 { DIM } else { ACC }, name) {
            self.cycle_mode = (self.cycle_mode + 1) % 4;
            let slot = self.queue_slot();
            self.back.clear();
            self.back.slot = slot;
            self.dirty = true;
            self.say(["列表循环", "单曲循环", "随机播放", "顺序播放"][self.cycle_mode as usize]);
        }
        if i == 1 {
            txt(ui, pos2(x, y), Align2::CENTER_CENTER, "1", 9., 2, ACC, 10.);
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
    pub(super) fn volume(&mut self, ui: &mut Ui, r: Rect, deep: bool) {
        let y = r.center().y;
        let col = if deep { pale(177) } else { DIM };
        let left = if self.volume == 0. {
            S::VolumeOff
        } else if deep || self.volume < 0.45 {
            S::VolumeLow
        } else {
            S::VolumeHigh
        };
        if icon(
            ui,
            r.left() + 10.,
            y,
            if deep { 16. } else { 19. },
            left,
            col,
            "静音 / 恢复",
        ) {
            self.mute()
        }
        if deep && icon(ui, r.right() - 10., y, 20., S::VolumeHigh, col, "最大音量") {
            self.set_volume(1.)
        }
        let track = rect(
            r.left() + 32.,
            y - 11.,
            r.width() - if deep { 64. } else { 34. },
            22.,
        );
        if let Some(v) = slider(
            ui,
            track,
            "vol",
            self.volume,
            if deep { pale(183) } else { FG },
            if deep { 5. } else { 3. },
            false,
        ) {
            self.set_volume(v)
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
        let r_timer = center(r.right() - 92., y + 23., 102., 32.);
        if !self.deck.active() {
            label(ui, x + 5., y + 22., "播放队列", 20., 2, FG, 90.);
            label(
                ui,
                x + 96.,
                y + 23.,
                self.queue.len().to_string(),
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
        let fill = if active {
            ACC.gamma_multiply(if hover { 0.20 } else { 0.12 })
        } else {
            pale(if hover { 23 } else { 11 })
        };
        if self.glass {
            crate::glass::surface(ui, r_timer, 16., fill, if self.reduced { 0. } else { 0.21 });
        } else {
            ui.painter().rect_filled(r_timer, 16., fill);
        }
        let timer_x = r_timer.left()
            + match self.timer {
                Sleep::Off => 34.,
                Sleep::AfterTrack => 21.,
                Sleep::At(_) => 28.,
            };
        draw(ui, timer_x, r_timer.center().y, 17., S::Timer, color);
        label(
            ui,
            timer_x + 16.,
            r_timer.center().y,
            status,
            13.,
            1,
            color,
            r_timer.right() - timer_x - 22.,
        );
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
            txt(
                ui,
                list.center(),
                Align2::CENTER_CENTER,
                "队列为空",
                15.,
                1,
                DIM,
                list.width(),
            );
            return;
        }
        let current_slot = self.queue_slot();
        ui.scope_builder(UiBuilder::new().max_rect(list), |ui| {
            ui.set_clip_rect(list);
            ui.spacing_mut().item_spacing.y = 2.;
            ScrollArea::vertical().id_salt("queue").show_rows(
                ui,
                56.,
                self.queue.len(),
                |ui, range| {
                    for n in range {
                        let i = self.queue[n];
                        let (r, _) =
                            ui.allocate_exact_size(vec2(list.width() - 8., 56.), Sense::hover());
                        let Some(t) = self.queue_track(i) else {
                            continue;
                        };
                        let y = r.center().y;
                        let resp = hit(ui, rect(x, y - 27., r.width() - 40., 54.), ("jump", n));
                        let on = Some(n) == current_slot;
                        if on {
                            ui.painter().rect(
                                r,
                                12.,
                                ACC.gamma_multiply(if resp.hovered() { 0.17 } else { 0.12 }),
                                Stroke::new(1_f32, ACC.gamma_multiply(0.16)),
                                StrokeKind::Inside,
                            );
                            draw(
                                ui,
                                r.right() - 18.,
                                y,
                                16.,
                                if !self.engine.is_playing() {
                                    S::PauseFill
                                } else if self.volume == 0. {
                                    S::VolumeOff
                                } else {
                                    S::VolumeLow
                                },
                                ACC,
                            );
                        } else if resp.hovered() || resp.has_focus() {
                            let alpha = if resp.is_pointer_button_down_on() {
                                24
                            } else {
                                14
                            };
                            ui.painter().rect_filled(r, 12., pale(alpha));
                        }
                        let thumb = rect(x + 8., y - 19., 38., 38.);
                        if let Some(index) = i.local() {
                            self.thumb(ui, thumb, index);
                        } else {
                            ui.painter().rect_filled(thumb, 7., pale(14));
                            draw(ui, x + 27., y, 22., S::Cloud, DIM);
                        }
                        label(
                            ui,
                            x + 58.,
                            y - 10.,
                            t.title,
                            15.,
                            1,
                            if on { ACC } else { FG },
                            r.width() - 106.,
                        );
                        label(
                            ui,
                            x + 58.,
                            y + 11.,
                            t.artist,
                            13.,
                            0,
                            if self.deep { pale(181) } else { DIM },
                            r.width() - 106.,
                        );
                        if resp.clicked() {
                            self.back.slot = Some(n);
                            self.select_queue(i)
                        }
                        if !on && icon(ui, r.right() - 17., y, 14., S::Close, DIM, "移出队列") {
                            self.queue.remove(n);
                            if self.server_queue.pending == Some(i) {
                                self.sources.cancel_song();
                                self.server_queue.pending = None;
                            }
                            self.back.clear();
                            self.back.slot =
                                current_slot.map(|slot| if slot > n { slot - 1 } else { slot });
                            self.dirty = true;
                            break;
                        }
                    }
                },
            );
        });
    }

    pub(super) fn dock(&mut self, ui: &mut Ui, r: Rect) {
        let show_time = r.width() > 1030.;
        let r = Rect::from_min_max(r.min + vec2(12., 4.), r.max - vec2(12., 10.));
        if self.glass {
            crate::glass::surface(
                ui,
                r,
                22.,
                Color32::from_rgba_unmultiplied(38, 42, 52, 228),
                if self.reduced { 0. } else { 0.48 },
            );
        } else {
            ui.painter().rect(
                r,
                22.,
                Color32::from_rgb(33, 36, 44),
                Stroke::new(1_f32, pale(19)),
                StrokeKind::Inside,
            );
        }
        let dur = self.duration();
        let pos = self.position();
        // Keep the entire seek hit area above the cover and inside the rounded face.
        let c = r.center() + vec2(0., 3.);
        if let Some(v) = slider(
            ui,
            rect(r.left() + 26., r.top(), r.width() - 52., 16.),
            "dock-progress",
            pos / dur.max(0.01),
            ACC,
            2.5,
            true,
        ) {
            self.seek(v * dur)
        }
        let t = self.track();
        let cover = rect(r.left() + 13., c.y - 27., 54., 54.);
        let text_x = cover.right() + 14.;
        let w = (c.x - text_x - 180.).clamp(92., 232.);
        let lifting = self.reveal.lift(false, cover, 11.);
        if !lifting {
            self.artwork(ui, cover, 11.);
            ui.painter()
                .rect_stroke(cover, 11., Stroke::new(1_f32, pale(25)), StrokeKind::Inside);
        }
        let info = hit(
            ui,
            rect(
                cover.left(),
                cover.top(),
                text_x + w - cover.left(),
                cover.height(),
            ),
            "dock-art",
        );
        if !lifting && (info.hovered() || info.has_focus()) {
            ui.painter()
                .rect_filled(cover, 11., Color32::from_black_alpha(104));
            draw(ui, cover.center().x, c.y, 22., S::ExpandLess, FG);
        }
        if info.on_hover_text("打开沉浸播放").clicked() {
            self.open_player(false);
        }
        let pending = self
            .server_queue
            .pending
            .and_then(|id| self.queue_track(id));
        let buffering = pending.is_some() || self.deck.pending();
        let message;
        let description = if let Some(next) = pending {
            message = format!("缓冲中  ·  {}", next.title);
            &message
        } else if self.deck.active() {
            message = self.deck.subtitle(&t.artist);
            &message
        } else {
            &t.artist
        };
        let title = if t.title.is_empty() {
            "尚未选择歌曲"
        } else {
            &t.title
        };
        let title_y = if description.is_empty() {
            c.y
        } else {
            c.y - 11.
        };
        label(ui, text_x, title_y, title, 15.5, 1, FG, w);
        label(
            ui,
            text_x,
            c.y + 12.,
            description,
            13.,
            0,
            if buffering { ACC } else { DIM },
            w,
        );
        let width = ui
            .painter()
            .layout_no_wrap(title.to_owned(), font(15.5, 1), FG)
            .size()
            .x
            .min(w);
        if (self.current.is_some() || self.deck.active())
            && icon(
                ui,
                text_x + width + 22.,
                title_y,
                18.,
                if t.favorite {
                    S::FavoritesFill
                } else {
                    S::Favorites
                },
                if t.favorite { HEART } else { DIM },
                "喜欢当前歌曲",
            )
        {
            self.heart()
        }
        let x = c.x;
        let y = c.y;
        self.cycle(ui, x - 106., y);
        if icon(ui, x - 54., y, 23., S::SkipPreviousFill, FG, "上一首") {
            self.step(true, false)
        }
        let play = hit(ui, center(x, y, 48., 48.), "dock-play");
        let pressed = play.is_pointer_button_down_on();
        let radius = if !self.reduced && pressed {
            21.5
        } else if !self.reduced && play.hovered() {
            24.
        } else {
            23.
        };
        let fill = if pressed {
            ACC
        } else if play.hovered() {
            WHITE
        } else {
            FG
        };
        ui.painter().circle_filled(c, radius, fill);
        if play.has_focus() {
            ui.painter()
                .circle_stroke(c, 26., Stroke::new(1.5_f32, ACC));
        }
        let playing = self.engine.is_playing();
        draw(
            ui,
            x + if playing { 0. } else { 1. },
            y,
            24.,
            if playing { S::PauseFill } else { S::PlayFill },
            BASE,
        );
        if play.on_hover_text("播放 / 暂停    Space").clicked() {
            self.toggle()
        }
        if icon(ui, x + 54., y, 23., S::SkipNextFill, FG, "下一首") {
            self.step(false, false)
        }
        if icon(
            ui,
            x + 106.,
            y,
            20.,
            S::Playlist,
            if self.queue_open { ACC } else { DIM },
            "播放队列",
        ) {
            self.queue_open = !self.queue_open;
            if self.queue_open {
                ui.memory_mut(|m| m.stop_text_input());
            }
        }
        let right = r.right() - 218.;
        if self.deck.active() {
            let badge = rect(right - 76., y - 15., 76., 30.);
            if pill(ui, badge, None, self.deck.badge(), false) {
                self.deck.options = true;
            }
        }
        if show_time && (!self.deck.active() || r.width() > 1110.) {
            txt(
                ui,
                pos2(right - if self.deck.active() { 91. } else { 0. }, y),
                Align2::RIGHT_CENTER,
                format!("{}  /  {}", clock_text(pos), clock_text(dur)),
                13.,
                0,
                DIM,
                128.,
            );
        }
        self.volume(ui, rect(r.right() - 195., y - 13., 106., 26.), false);
        if icon(
            ui,
            r.right() - 67.,
            y,
            19.,
            S::QuotationMarks,
            if self.overlay.is_open() { ACC } else { DIM },
            if self.overlay.is_open() {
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
}
