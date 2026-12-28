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
        self.sources.cancel_song();
        self.server_queue.pending = None;
        let changed = self.current != Some(i) || self.remote.is_some();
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
        if self.current.is_none() && self.remote.is_none() {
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
        if let Some(i) = self.current {
            self.like(i)
        } else {
            self.say("收藏仅适用于本地曲库")
        }
    }
    pub(super) fn more(&mut self) {
        if self.current.is_some() {
            self.menu = self.current
        } else {
            self.say("当前为个人服务器曲目")
        }
    }
    pub(super) fn cycle(&mut self, ui: &mut Ui, x: f32, y: f32) {
        let i = self.cycle_mode as usize;
        let name = ["列表循环", "单曲循环", "随机播放", "顺序播放"][i];
        let ico = [S::Refresh, S::Refresh, S::Sort2, S::OrderedList][i];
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
        let key = |k| ctx.input(|i| i.key_pressed(k));
        if self.updates.reviewing()
            || self.relocation.is_some()
            || self.finder.is_some()
            || self.lyric_editor.is_some()
            || (self.page == Page::Qq && !self.deep && self.qq.dialog_open())
        {
            return;
        }
        if key(Key::Escape) {
            if self.menu.is_some()
                || self.delete_list.is_some()
                || self.new_list.is_some()
                || self.clear_history
            {
                self.menu = None;
                self.delete_list = None;
                self.new_list = None;
                self.add_to = None;
                self.clear_history = false;
            } else if self.queue_open {
                self.queue_open = false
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
        if ctx.input(|i| i.modifiers.command) {
            if key(Key::O) {
                self.pick(false)
            }
            if key(Key::J) {
                self.queue_open = !self.queue_open;
            }
            if key(Key::K) {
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
        let x = r.left();
        let y = r.top();
        label(
            ui,
            x + 5.,
            y + 22.,
            format!("播放队列   {}", self.queue.len()),
            21.,
            2,
            FG,
            r.width() - 154.,
        );
        use crate::timer::Sleep;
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
        let r_timer = center(r.right() - 92., y + 23., 102., 32.);
        let resp = hit(ui, r_timer, "sleep");
        if resp.hovered() || self.timer != Sleep::Off {
            ui.painter().rect_filled(r_timer, 15., pale(19));
        }
        let color = if self.timer == Sleep::Off { DIM } else { ACC };
        draw(
            ui,
            r_timer.left() + 18.,
            r_timer.center().y,
            17.,
            S::Timer,
            color,
        );
        label(
            ui,
            r_timer.left() + 33.,
            r_timer.center().y,
            status,
            13.,
            1,
            color,
            68.,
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
        if icon(
            ui,
            r.right() - 18.,
            y + 23.,
            17.,
            S::Close1,
            DIM,
            "收起队列",
        ) {
            self.queue_open = false
        }
        let list = rect(x, y + 54., r.width(), r.height() - 58.);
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
                        if on || resp.hovered() {
                            ui.painter()
                                .rect_filled(r, 9., pale(if on { 24 } else { 12 }));
                        }
                        if let Some(index) = i.local() {
                            self.thumb(ui, rect(x + 8., y - 19., 38., 38.), index);
                        } else {
                            draw(ui, x + 27., y, 22., S::CloudCloudDrive, DIM);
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
                            12.,
                            0,
                            pale(162),
                            r.width() - 106.,
                        );
                        if resp.clicked() {
                            self.back.slot = Some(n);
                            self.select_queue(i)
                        }
                        if !on && icon(ui, r.right() - 17., y, 14., S::Close1, DIM, "移出队列")
                        {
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
        ui.painter()
            .rect_filled(r, 0, Color32::from_rgb(33, 36, 44));
        let dur = self.duration();
        let pos = self.position();
        let c = r.center();
        if let Some(v) = slider(
            ui,
            rect(r.left(), r.top() - 8., r.width(), 16.),
            "dock-progress",
            pos / dur.max(0.01),
            ACC,
            3.,
            true,
        ) {
            self.seek(v * dur)
        }
        let t = self.track();
        let cover = rect(24., c.y - 27., 54., 54.);
        self.artwork(ui, cover, 8.);
        let info = hit(
            ui,
            rect(24., c.y - 28., (c.x - 242.).min(272.), 56.),
            "dock-art",
        );
        if info.hovered() {
            ui.painter()
                .rect_filled(cover, 8., Color32::from_black_alpha(96));
            draw(ui, cover.center().x, c.y, 22., S::ExpandLess, FG);
        }
        if info.on_hover_text("打开沉浸播放").clicked() {
            self.deep = true;
        }
        let w = (c.x - 305.).clamp(92., 195.);
        label(
            ui,
            92.,
            c.y - 11.,
            if t.title.is_empty() {
                "尚未选择歌曲"
            } else {
                &t.title
            },
            15.,
            1,
            FG,
            w,
        );
        let pending = self
            .server_queue
            .pending
            .and_then(|id| self.queue_track(id));
        let message;
        let description = if let Some(next) = pending {
            message = format!("缓冲中  ·  {}", next.title);
            &message
        } else {
            &t.artist
        };
        label(ui, 92., c.y + 12., description, 13., 0, DIM, w);
        let width = ui
            .painter()
            .layout_no_wrap(t.title.clone(), font(15., 1), FG)
            .size()
            .x
            .min(w);
        if self.current.is_some()
            && icon(
                ui,
                115. + width,
                c.y - 10.,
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
        if icon(ui, x - 54., y, 23., S::PreviousFill, FG, "上一首") {
            self.step(true, false)
        }
        let play = hit(ui, center(x, y, 48., 48.), "dock-play");
        ui.painter()
            .circle_filled(c, if play.hovered() { 24. } else { 22. }, FG);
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
        if icon(ui, x + 54., y, 23., S::NextFill, FG, "下一首") {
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
            self.queue_open = !self.queue_open
        }
        if r.width() > 1030. {
            txt(
                ui,
                pos2(r.right() - 230., y),
                Align2::RIGHT_CENTER,
                format!("{}  /  {}", clock_text(pos), clock_text(dur)),
                13.,
                0,
                DIM,
                128.,
            );
        }
        self.volume(ui, rect(r.right() - 198., y - 13., 115., 26.), false);
        if icon(
            ui,
            r.right() - 41.,
            y,
            20.,
            S::ZoomInFullScreen,
            DIM,
            "沉浸播放",
        ) {
            self.deep = true;
        }
    }
}
