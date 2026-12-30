use super::*;

// Give the dialog's own title a second drag handle. Leave the close
// affordance, buttons and code image entirely outside this hit region.
pub(super) fn dialog_drag(ui: &mut Ui, mut header: Rect) {
    header.max.x -= 40.;
    window_drag::caption(header);
    if !ui.input(|i| i.viewport().fullscreen.unwrap_or(false))
        && ui
            .interact(
                header,
                ui.make_persistent_id("dialog-title-drag"),
                Sense::drag(),
            )
            .drag_started_by(PointerButton::Primary)
    {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
}

impl App {
    pub(super) fn desktop(&mut self, ui: &mut Ui, r: Rect) {
        let side = (r.width() * 0.174).clamp(174., 228.);
        let h = r.height() - 96.;
        self.sidebar(ui, rect(0., 0., side, h));
        let pad = (r.width() * 0.029).clamp(24., 52.);
        let body = rect(side + pad, 78., r.width() - side - pad * 2., h - 90.);
        self.topbar(ui, body, r);
        let x = body.left();
        let y = body.top();
        let w = body.width();
        match self.page {
            Page::Qq => {
                self.qq
                    .set_playback(self.deck.current_mid(), self.engine.is_playing());
                self.qq.server_ready(self.sources.ready_versions());
                if let Some(a) = self.qq.show(
                    ui,
                    body,
                    &self.lib.tracks,
                    &self.lib.qq_lists,
                    self.glass,
                    self.reduced,
                ) {
                    match a {
                        qqview::Action::Play(i) => {
                            self.start_at(i, (0..self.lib.tracks.len()).collect())
                        }
                        qqview::Action::Lyrics(item, index) => {
                            let track = index.and_then(|i| self.lib.tracks.get(i));
                            self.finder = Some(lyric_finder::Finder::new(item, track, false));
                        }
                        qqview::Action::Import => self.import(),
                        qqview::Action::Export(index) => self.export_qq(index),
                        qqview::Action::ChooseServer { list, row } => {
                            self.choose_version(list, row)
                        }
                        qqview::Action::RestoreServers(list) => self.restore_versions(list),
                        qqview::Action::MixedQueue {
                            list,
                            row,
                            playable,
                        } => self.start_mixed(list, row, playable),
                        qqview::Action::Bind { list, row, choice } => {
                            if self
                                .lib
                                .qq_lists
                                .get_mut(list)
                                .is_some_and(|p| p.set_binding(row, choice))
                            {
                                self.dirty = true;
                                self.qq.library_changed();
                            }
                        }
                        qqview::Action::Queue { slot, tracks } => self.start_at(slot, tracks),
                        qqview::Action::Search(q) => self.qq.submit(ui.ctx(), q),
                        qqview::Action::Server(title, artist) => {
                            self.sources.search_from_qq(ui.ctx(), &title, &artist);
                            self.page = Page::Server;
                        }
                        qqview::Action::Save(list) => self.stage_playlist(list),
                        qqview::Action::Refresh(id) => self.qq.open_personal(id, String::new()),
                        qqview::Action::Remove(i) => {
                            if i < self.lib.qq_lists.len() {
                                self.lib.qq_lists.remove(i);
                                self.qq_refresh_favorite();
                                self.dirty = true;
                                self.say("已移除歌单，音乐文件保留");
                            }
                        }
                        qqview::Action::Local(list) => {
                            self.page = Page::List(self.lib.playlists.len());
                            self.lib.playlists.push(list);
                            self.catalog_cache.invalidate();
                            self.query.clear();
                            self.dirty = true;
                        }
                        qqview::Action::OnlineList(id) => self.qq.open_list(id),
                        qqview::Action::OnlineSong { songs, slot } => self.start_qq(songs, slot),
                        qqview::Action::Open(url) => self.open_qq_action(url),
                        qqview::Action::Account => self.account.open(),
                        qqview::Action::AddToQueue { song, next } => self.queue_qq_song(song, next),
                        qqview::Action::Favorite(song) => self.save_qq_like(song, false),
                        qqview::Action::MyPlaylists => self.account.show_playlists(ui.ctx()),
                        qqview::Action::Daily => self.account.show_daily(ui.ctx()),
                        qqview::Action::Browse(target, title) => self.qq.open_works(target, title),
                        qqview::Action::Quality => self.deck.options = true,
                    }
                }
            }
            Page::Server => {
                label(ui, x, y + 20., "个人服务器", 28., 2, FG, w);
                self.version_return(ui, body);
                if let Some(selection) = self
                    .sources
                    .show(ui, rect(x, y + 64., w, body.height() - 68.))
                {
                    self.accept_remote(selection);
                }
                if let Some((id, song)) = self.sources.take_next() {
                    self.enqueue_remote(id, song);
                }
            }
            Page::Settings => self.settings(ui, body),
            _ => {
                let mut list = body;
                if self.page == Page::Home
                    && self.query.trim().is_empty()
                    && !self.lib.tracks.is_empty()
                {
                    let bh = (r.height() * 0.28).clamp(154., 288.);
                    self.hero(ui, rect(x, y, w, bh));
                    list.min.y += bh + 23.;
                }
                self.catalog(ui, list);
            }
        }
        self.dock(ui, rect(0., h, r.width(), 96.));
        if self.queue_open && ui.is_enabled() {
            // A compact window still needs room above the queue for the
            // title-bar actions, including Close and Maximize.
            let height = (h - 86.).min(470.);
            let q = rect(r.right() - 380., h - height - 10., 366., height);
            Area::new(Id::new("queue-overlay"))
                .order(Order::Foreground)
                .fixed_pos(q.min)
                .movable(false)
                .show(ui.ctx(), |ui| {
                    ui.set_min_size(q.size());
                    let frame = Rect::from_min_size(ui.min_rect().min, q.size());
                    if self.glass {
                        crate::glass::surface(
                            ui,
                            frame,
                            19.,
                            Color32::from_rgba_unmultiplied(27, 31, 41, 253),
                            if self.reduced { 0. } else { 0.5 },
                        );
                    } else {
                        ui.painter().rect(
                            frame,
                            18.,
                            PANEL,
                            Stroke::new(1_f32, pale(20)),
                            StrokeKind::Inside,
                        );
                    }
                    self.queue_view(ui, frame.shrink(15.));
                });
            if ui.input(|i| {
                i.pointer.any_pressed()
                    && i.pointer
                        .interact_pos()
                        .is_some_and(|p| !q.contains(p) && p.y < h)
            }) {
                self.queue_open = false;
            }
        }
    }
    fn nav(&mut self, ui: &mut Ui, r: Rect, page: Page, s: &str, i: S) {
        let active = page == self.page;
        let response = hit(ui, r, ("nav", page));
        let y = r.center().y;
        if active && self.glass {
            crate::glass::surface(
                ui,
                r,
                12.,
                Color32::from_rgba_unmultiplied(65, 92, 134, 121),
                if self.reduced { 0. } else { 0.40 },
            );
        } else if active || response.hovered() || response.has_focus() {
            ui.painter().rect_filled(
                r,
                11.,
                if active {
                    Color32::from_rgb(47, 61, 83)
                } else {
                    pale(12)
                },
            );
        }
        let col = if active {
            ACC
        } else {
            Color32::from_rgb(213, 219, 231)
        };
        draw(
            ui,
            r.left() + 23.,
            y,
            20.,
            i,
            if page == Page::Qq {
                Color32::from_rgb(76, 217, 153)
            } else {
                col
            },
        );
        label(
            ui,
            r.left() + 45.,
            y - 0.5,
            s,
            15.,
            if active { 1 } else { 0 },
            col,
            r.width() - 52.,
        );
        if response.clicked() {
            if page == Page::Qq && active {
                self.qq.select_section(4);
            }
            self.page = page;
            self.query.clear();
            self.sort = 0;
            self.queue_open = false;
        }
    }
    fn sidebar(&mut self, ui: &mut Ui, r: Rect) {
        let w = r.width();
        let h = r.height();
        let y = 36.;
        gradient(
            ui,
            r,
            Color32::from_rgb(31, 36, 47),
            Color32::from_rgb(25, 28, 34),
            true,
        );
        ui.painter()
            .vline(w, r.y_range(), Stroke::new(1_f32, pale(10)));
        brand(ui, pos2(37., y));
        label(
            ui,
            61.,
            y,
            "Luma Music",
            if w < 192. { 16. } else { 18. },
            2,
            FG,
            w - 68.,
        );
        let sh = if h < 565. { 38. } else { 43. };
        let row = |y| rect(13., y, w - 26., sh - 2.);
        label(ui, 27., 87., "音乐服务", 12., 1, QUIET, w - 55.);
        self.nav(ui, row(105.), Page::Qq, "QQ 音乐", S::MusicNote);
        self.nav(ui, row(105. + sh), Page::Server, "个人服务器", S::Cloud);
        let y = 148. + sh * 2.;
        label(ui, 27., y - 20., "我的音乐", 12., 1, QUIET, w - 55.);
        for (n, (p, t, i)) in [
            (Page::Home, "曲库", S::Music),
            (Page::Fav, "我喜欢", S::Favorites),
            (Page::Recent, "最近播放", S::ClockFill),
        ]
        .into_iter()
        .enumerate()
        {
            self.nav(ui, row(y + sh * n as f32), p, t, i);
        }
        let a = y + 3. * sh + 31.;
        label(ui, 27., a, "我的歌单", 12., 1, QUIET, 90.);
        if icon(ui, w - 33., a, 16., S::Add, DIM, "新建歌单") {
            self.new_list = Some(String::new());
            self.add_to = None;
        }
        let list = rect(13., a + 20., w - 26., h - a - sh - 47.);
        if self.lib.playlists.is_empty() {
            if list.height() > 24. {
                label(ui, 28., a + 39., "还没有歌单", 13., 0, QUIET, w - 40.);
            }
        } else {
            ui.scope_builder(UiBuilder::new().max_rect(list), |ui| {
                ui.set_clip_rect(list);
                ScrollArea::vertical()
                    .id_salt("sidebar-playlists")
                    .show_rows(ui, 34., self.lib.playlists.len(), |ui, range| {
                        for n in range {
                            let (r, _) = ui
                                .allocate_exact_size(vec2(list.width() - 4., 34.), Sense::hover());
                            self.nav(
                                ui,
                                r,
                                Page::List(n),
                                &self.lib.playlists[n].name.clone(),
                                S::Playlist,
                            );
                        }
                    });
            });
        }
        self.nav(ui, row(h - sh - 14.), Page::Settings, "设置", S::Settings);
    }

    fn title_drag(&self, ui: &mut Ui, bar: Rect, id: Id) {
        if self.full || !bar.is_positive() {
            return;
        }
        window_drag::caption(bar.shrink2(vec2(5., 5.)));
        let response = ui.interact(bar, id, Sense::click_and_drag());
        if response.drag_started_by(PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        } else if response.double_clicked_by(PointerButton::Primary) {
            let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
            ui.ctx()
                .send_viewport_cmd(ViewportCommand::Maximized(!maximized));
        }
    }

    // egui's modal backdrop correctly blocks all windows below it. Register
    // just the non-client controls on the modal layer, without re-enabling
    // navigation, the playlist, or the search field beneath the dialog.
    pub(super) fn qq_window_chrome(&self, ui: &mut Ui) {
        if self.full {
            return;
        }
        let r = ui.ctx().screen_rect();
        let old_clip = ui.clip_rect();
        let top = (ui.min_rect().top() - 25. - r.top()).clamp(0., 67.);
        ui.set_clip_rect(r);
        let width = r.width() - if self.deep { 230. } else { 128. };
        let left = if self.deep { 68. } else { 1. };
        self.title_drag(
            ui,
            rect(r.left() + left, r.top() + 1., width - left, top - 1.),
            ui.make_persistent_id("qq-window-title"),
        );
        if !self.deep {
            let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
            self.window_buttons(ui, r, r.top() + 37., maximized);
        }
        ui.set_clip_rect(old_clip);
    }

    fn topbar(&mut self, ui: &mut Ui, b: Rect, r: Rect) {
        let modal = self.account.visible() || self.deck.options;
        if !modal {
            self.title_drag(ui, rect(1., 1., r.width() - 128., 66.), Id::new("move"));
        }
        let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        let y = 37.;
        let x = b.left();
        if matches!(
            self.page,
            Page::Home | Page::Fav | Page::Recent | Page::List(_)
        ) {
            let wide = (b.width() - 360.).clamp(236., 400.);
            let field = rect(x, y - 18., wide, 36.);
            if !modal {
                window_drag::exclude(field.expand(3.));
                window_drag::exclude(rect(r.right() - 302., y - 22., 164., 44.));
            }
            if self.glass {
                crate::glass::surface(
                    ui,
                    field,
                    18.,
                    pale(10),
                    if self.reduced { 0. } else { 0.32 },
                );
            } else {
                ui.painter().rect_filled(field, 18., pale(17));
            }
            draw(ui, x + 20., y, 18., S::Search, DIM);
            let rejected = qqview::reject_key_paste(ui, Id::new("search"));
            let resp = ui.put(
                rect(x + 38., y - 14., wide - 85., 28.),
                TextEdit::singleline(&mut self.query)
                    .id(Id::new("search"))
                    .font(font(14., 0))
                    .hint_text(RichText::new("搜索曲库，回车查 QQ 音乐").color(QUIET))
                    .frame(false)
                    .vertical_align(Align::Center)
                    .margin(Margin::symmetric(0, 4)),
            );
            if rejected || (resp.changed() && qqview::contains_key(&self.query)) {
                zeroize::Zeroize::zeroize(&mut self.query);
                TextEdit::store_state(ui.ctx(), resp.id, Default::default());
                self.say(qqview::KEY_WARNING);
            } else if !self.query.is_empty() {
                if icon(ui, field.right() - 20., y, 15., S::Close, DIM, "清空搜索") {
                    self.query.clear();
                }
                if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    self.page = Page::Qq;
                    self.qq.submit(ui.ctx(), self.query.clone());
                }
            } else {
                txt(
                    ui,
                    pos2(field.right() - 15., y),
                    Align2::RIGHT_CENTER,
                    "Ctrl K",
                    11.,
                    0,
                    QUIET,
                    44.,
                );
            }
            let a = r.right() - 298.;
            if pill(
                ui,
                rect(a, y - 17., 108., 34.),
                Some(S::Add),
                "添加音乐",
                false,
            ) {
                self.pick(false)
            }
            if icon(ui, a + 130., y, 20., S::AddFolder, DIM, "添加文件夹") {
                self.pick(true)
            }
        } else {
            if !modal {
                window_drag::exclude(center(x + 12., y, 38., 38.));
            }
            if icon(ui, x + 12., y, 19., S::ChevronBackward, DIM, "返回曲库") {
                self.page = Page::Home;
                self.query.clear();
            }
            label(ui, x + 33., y, "曲库", 14., 1, DIM, 100.);
        }
        if !modal {
            self.window_buttons(ui, r, y, maximized);
        }
    }
    pub(super) fn window_buttons(&self, ui: &mut Ui, r: Rect, y: f32, maximized: bool) {
        let size_tip = if maximized { "还原" } else { "最大化" };
        for (n, tip) in ["最小化", size_tip, "关闭"].into_iter().enumerate() {
            let c = pos2(r.right() - 107. + n as f32 * 40., y);
            let res = hit(ui, center(c.x, c.y, 36., 30.), ("window-control", n));
            if res.hovered() {
                ui.painter().rect_filled(
                    res.rect,
                    7.,
                    if n == 2 {
                        Color32::from_rgb(213, 60, 76)
                    } else {
                        pale(24)
                    },
                );
            }
            let st = Stroke::new(1.35_f32, FG);
            if n == 0 {
                ui.painter().hline(c.x - 5.5..=c.x + 5.5, c.y, st);
            }
            if n == 1 {
                let front = if maximized {
                    // Only draw the exposed edges of the back window.
                    ui.painter().add(Shape::line(
                        vec![
                            c + vec2(-2.3, -3.),
                            c + vec2(-2.3, -5.3),
                            c + vec2(5.3, -5.3),
                            c + vec2(5.3, 2.3),
                            c + vec2(3., 2.3),
                        ],
                        st,
                    ));
                    center(c.x - 1.5, c.y + 1.5, 9., 9.)
                } else {
                    center(c.x, c.y, 11., 11.)
                };
                ui.painter().rect_stroke(front, 2., st, StrokeKind::Inside);
            }
            if n == 2 {
                for i in [-1., 1.] {
                    let d = vec2(5., 5. * i);
                    ui.painter().line_segment([c - d, c + d], st);
                }
            }
            if res.on_hover_text(tip).clicked() {
                ui.ctx().send_viewport_cmd(
                    [
                        ViewportCommand::Minimized(true),
                        ViewportCommand::Maximized(!maximized),
                        ViewportCommand::Close,
                    ][n]
                        .clone(),
                );
            }
        }
    }

    fn hero(&mut self, ui: &mut Ui, r: Rect) {
        if !ui.is_rect_visible(r) || ui.input(|i| i.viewport().minimized == Some(true)) {
            return;
        }
        let t = self.track();
        let h = r.height();
        let x = r.left() + h * 0.16;
        let y = r.top();
        let by = y + h * 0.80;
        let enter = center(x + 176., by, 124., 37.);
        let mut lenses = crate::scenes::Lenses::new(ui, r, self.glass, self.reduced);
        lenses.add(enter, 19., 0.06);
        let palette = self.fx.palette(ui.ctx(), self.palette, self.reduced);
        let audio = self.visual_audio(ui);
        self.fx.render(
            ui.painter(),
            r,
            crate::scenes::Frame {
                mode: crate::scenes::HERO,
                opacity: 1.,
                time: self.time * 0.55,
                palette,
                analysis: audio.as_ref(),
                lenses,
            },
        );

        // Both pieces move as a sleeve with an exposed record. The click
        // target stays still so hovering cannot make its own hit area drift.
        let side = (h * 0.80).min(r.width() * 0.28);
        let cx = r.right() - h * 0.14 - 0.91 * side;
        let cy = r.center().y;
        let cover = center(cx, cy, side, side);
        let target = Rect::from_min_max(cover.min, cover.max + vec2(0.41 * side, 0.));
        let response = hit(ui, target, "hero-cover");
        let hover = if self.reduced {
            0.
        } else {
            ui.ctx().animate_bool_with_time(
                response.id,
                response.hovered() || response.has_focus(),
                0.2,
            )
        };
        crate::vinyl::draw_disc(
            ui,
            pos2(cx + side * 0.41, cy),
            side * 0.493,
            self.time * 0.72,
            palette,
        );
        let art = cover.translate(vec2(-hover * side * 0.055, 0.));
        let radius = (side * 0.065).clamp(7., 14.);
        if !self.reveal.lift(true, art, radius) {
            ui.painter().add(
                Shadow {
                    offset: [0, 6],
                    blur: 21,
                    spread: 1,
                    color: Color32::from_black_alpha(105),
                }
                .as_shape(art, radius),
            );
            self.artwork(ui, art, radius);
            ui.painter().rect_stroke(
                art,
                radius,
                Stroke::new(1_f32, pale(44)),
                StrokeKind::Inside,
            );
        }
        if response.on_hover_text("打开沉浸播放").clicked() {
            self.open_player(true);
        }
        let playing = self.engine.is_playing();
        let sub = if playing {
            "正在播放"
        } else {
            "继续收听"
        };
        draw(ui, x + 8., y + h * 0.17, 16., S::SoundWave, pale(208));
        label(ui, x + 24., y + h * 0.17, sub, 13., 1, pale(215), 172.);
        let text_width = (cover.left() - x - 0.20 * side).min(r.width() * 0.60);
        label(
            ui,
            x,
            y + h * 0.38,
            t.title,
            (h * 0.174).clamp(28., 44.),
            2,
            WHITE,
            text_width,
        );
        let artist = if t.album.trim().is_empty() {
            t.artist
        } else {
            format!("{}   ·   {}", t.artist, t.album)
        };
        label(ui, x, y + h * 0.56, artist, 15., 1, pale(216), text_width);
        if pill(
            ui,
            center(x + 51., by, 102., 37.),
            Some(if playing { S::PauseFill } else { S::PlayFill }),
            if playing { "暂停" } else { "播放" },
            true,
        ) {
            self.toggle();
        }
        let action = hit(ui, enter, "hero-immersive");
        let tint = match (
            self.glass && self.fx.supports_lenses(),
            action.hovered() || action.has_focus(),
        ) {
            (true, false) => 12,
            (true, true) => 34,
            (false, false) => 29,
            (false, true) => 45,
        };
        ui.painter().rect_filled(enter, 19., pale(tint));
        draw(ui, enter.left() + 29., by, 17., S::ZoomInFullScreen, FG);
        label(ui, enter.left() + 44., by, "沉浸播放", 14., 1, FG, 78.);
        if action.clicked() {
            self.open_player(true);
        }
    }
    pub(super) fn edges(&self, ui: &mut Ui, r: Rect) {
        if self.finder.is_some()
            || self.lyric_editor.is_some()
            || self.full
            || self.dialog_open()
            || ui.input(|i| i.viewport().maximized.unwrap_or(false))
        {
            return;
        }
        use ResizeDirection::*;
        let Some(p) = ui.input(|i| i.pointer.hover_pos()) else {
            return;
        };
        let w = r.width();
        let h = r.height();
        let (dir, cursor) = match (p.x < 5., p.x > w - 5., p.y < 5., p.y > h - 5.) {
            (true, _, true, _) => (NorthWest, CursorIcon::ResizeNwSe),
            (true, _, _, true) => (SouthWest, CursorIcon::ResizeNeSw),
            (_, true, true, _) => (NorthEast, CursorIcon::ResizeNeSw),
            (_, true, _, true) => (SouthEast, CursorIcon::ResizeNwSe),
            (true, _, _, _) => (West, CursorIcon::ResizeHorizontal),
            (_, true, _, _) => (East, CursorIcon::ResizeHorizontal),
            (_, _, true, _) => (North, CursorIcon::ResizeVertical),
            (_, _, _, true) => (South, CursorIcon::ResizeVertical),
            _ => return,
        };
        ui.ctx().set_cursor_icon(cursor);
        if ui.input(|i| i.pointer.primary_pressed()) {
            ui.ctx()
                .send_viewport_cmd(ViewportCommand::BeginResize(dir))
        }
    }
    // Only these four states belong to the shared library actions modal.
    // An unrelated modal also blocks shortcuts but renders its own contents.
    pub(super) fn library_action_open(&self) -> bool {
        self.menu.is_some()
            || self.new_list.is_some()
            || self.delete_list.is_some()
            || self.clear_history
    }
    pub(super) fn dialog_open(&self) -> bool {
        self.library_action_open()
            || self.account.visible()
            || self.deck.options
            || self.versions.open()
            || self.updates.reviewing()
            || self.relocation.is_some()
    }
    pub(super) fn close_library_action(&mut self) {
        self.menu = None;
        self.delete_list = None;
        self.new_list = None;
        self.add_to = None;
        self.clear_history = false;
    }

    pub(super) fn remove(&mut self, i: usize) {
        self.catalog_cache.invalidate();
        self.qq.library_changed();
        let t = self.lib.tracks.remove(i);
        self.deck.handoff.retain_mut(|id| {
            if let QueueId::Local(j) = id {
                if *j == i {
                    return false;
                }
                if *j > i {
                    *j -= 1;
                }
            }
            true
        });
        if let Some((Some(previous), time, slot)) = self.deck.bookmark {
            if previous == i {
                self.deck.bookmark = Some((None, 0., 0));
            } else if previous > i {
                self.deck.bookmark = Some((Some(previous - 1), time, slot));
            }
        }
        for p in &mut self.lib.playlists {
            p.paths.retain(|path| *path != t.path)
        }
        let occurrence = self.occurrence();
        self.queue.retain(|j| j.local() != Some(i));
        for id in &mut self.queue {
            if let QueueId::Local(j) = id
                && *j > i
            {
                *j -= 1;
            }
        }
        self.back.clear();
        if self.current == Some(i) {
            self.loaded = false;
            self.resume_at = 0.;
            self.engine.stop();
            self.history_index = None;
            self.current = self
                .queue
                .iter()
                .find_map(|entry| entry.local())
                .or_else(|| (!self.lib.tracks.is_empty()).then_some(0));
            self.load_art(&self.ctx.clone());
            if self.current.is_none() {
                self.deep = false;
            }
        } else if let Some(j) = &mut self.current
            && *j > i
        {
            *j -= 1;
        }
        self.back.slot = order::locate(&self.queue, self.active_id(), occurrence);
        self.dirty = true;
    }
    pub(super) fn overlays(&mut self, ui: &mut Ui, r: Rect) {
        if self
            .notice
            .as_ref()
            .is_some_and(|(t, _)| t.elapsed().as_secs_f32() > 3.4)
        {
            self.notice = None;
        }
        if self.busy > 0 || self.notice.is_some() {
            let s = if self.busy > 0 {
                "正在整理曲库…"
            } else {
                &self.notice.as_ref().unwrap().1
            };
            let w = (ui
                .painter()
                .layout_no_wrap(s.into(), font(14., 1), FG)
                .size()
                .x
                + 44.)
                .min(r.width() - 64.);
            let (y, w) = if self.deep {
                (
                    super::immersive::toast_y(r, self.mode),
                    w.min(r.width() - 360.),
                )
            } else {
                (r.bottom() - 126., w)
            };
            let t = center(r.center().x, y, w, 42.);
            ui.interact(t, ui.id().with("notice-guard"), Sense::click());
            ui.painter().rect(
                t,
                18.,
                Color32::from_rgb(49, 55, 67),
                Stroke::new(1_f32, pale(30)),
                StrokeKind::Inside,
            );
            txt(
                ui,
                t.center(),
                Align2::CENTER_CENTER,
                s,
                14.,
                1,
                WHITE,
                w - 22.,
            );
            if let Some((start, _)) = &self.notice {
                ui.ctx().request_repaint_after(
                    Duration::from_millis(3405).saturating_sub(start.elapsed()),
                );
            }
        }
        if self.updates.reviewing() {
            self.playlist_review(ui);
            return;
        }
        if self.relocation.is_some() {
            self.review_moved(ui);
            return;
        }
        if !self.library_action_open() {
            return;
        }
        let mut close = false;
        let response = Modal::new(Id::new("actions"))
            .frame(
                Frame::window(ui.style())
                    .inner_margin(24.)
                    .corner_radius(18.),
            )
            .show(ui.ctx(), |ui| {
                ui.set_width(338.);
                ui.spacing_mut().item_spacing.y = 9.;
                if let Some(i) = self.menu {
                    let t = self.lib.tracks[i].clone();
                    ui.heading(&t.title);
                    ui.label(&t.artist);
                    ui.separator();
                    if ui.button("下一首播放").clicked() {
                        if self.current != Some(i) && !self.offer_after_qq(QueueId::Local(i)) {
                            let current = self.active_id();
                            order::play_next(
                                &mut self.queue,
                                current,
                                QueueId::Local(i),
                                &mut self.back,
                            );
                            self.dirty = true;
                            self.say("已加入下一首");
                        }
                        close = true;
                    }
                    if ui.button("在线查找歌词…").clicked() {
                        self.find_lyrics(i);
                        close = true;
                    }
                    if ui.button("编辑歌词与校时…").clicked() {
                        self.edit_lyrics(i);
                        close = true;
                    }
                    if ui.button("关联歌词文件…").clicked() {
                        self.link_lyrics(i);
                        close = true;
                    }
                    if t.lyric_file.is_some() && ui.button("取消歌词关联").clicked() {
                        self.lib.tracks[i].lyric_file = None;
                        self.dirty = true;
                        if self.current == Some(i) {
                            self.load_art(ui.ctx());
                        }
                        close = true;
                    }
                    if ui.button("在 QQ 音乐中搜索").clicked() {
                        self.page = Page::Qq;
                        self.deep = false;
                        self.queue_open = false;
                        self.qq.submit(ui.ctx(), t.title.clone());
                        close = true;
                    }
                    ui.separator();
                    ui.strong("添加到歌单");
                    ScrollArea::vertical().max_height(132.).show(ui, |ui| {
                        for (n, p) in self.lib.playlists.iter_mut().enumerate() {
                            let has = p.paths.contains(&t.path);
                            if ui
                                .push_id(n, |ui| ui.selectable_label(has, &p.name))
                                .inner
                                .clicked()
                            {
                                self.catalog_cache.invalidate();
                                if has {
                                    p.paths.retain(|path| *path != t.path)
                                } else {
                                    p.paths.push(t.path.clone())
                                }
                                self.dirty = true;
                                close = true;
                            }
                        }
                    });
                    if ui.button("＋ 新建歌单").clicked() {
                        self.new_list = Some(String::new());
                        self.add_to = Some(i);
                        self.menu = None;
                    }
                    ui.separator();
                    if ui.button("从曲库移除，保留文件").clicked() {
                        self.remove(i);
                        close = true;
                    }
                } else if let Some(name) = self.new_list.as_mut() {
                    ui.heading("新建歌单");
                    let resp = ui.add(
                        TextEdit::singleline(name)
                            .hint_text("歌单名称")
                            .char_limit(60)
                            .desired_width(320.),
                    );
                    if !resp.lost_focus() {
                        resp.request_focus()
                    }
                    if (ui
                        .add_enabled(!name.trim().is_empty(), Button::new("创建"))
                        .clicked()
                        || ui.input(|i| i.key_pressed(Key::Enter)))
                        && !name.trim().is_empty()
                    {
                        let paths = self
                            .add_to
                            .and_then(|i| self.lib.tracks.get(i))
                            .map(|t| vec![t.path.clone()])
                            .unwrap_or_default();
                        self.catalog_cache.invalidate();
                        self.lib.playlists.push(Playlist {
                            name: name.trim().into(),
                            paths,
                        });
                        self.dirty = true;
                        close = true;
                    }
                } else if let Some(i) = self.delete_list {
                    ui.heading("删除歌单？");
                    ui.label(format!(
                        "将移除「{}」，歌曲文件会保留。",
                        self.lib.playlists[i].name
                    ));
                    if ui.button("确认删除").clicked() {
                        self.lib.playlists.remove(i);
                        self.catalog_cache.invalidate();
                        self.page = Page::Home;
                        self.dirty = true;
                        close = true;
                    }
                } else if self.clear_history {
                    ui.heading("清除本机播放记录？");
                    ui.label("清除后无法恢复播放记录。");
                    if ui.button("确认清除").clicked() {
                        self.lib.history.clear();
                        self.lib.remote_titles.clear();
                        self.catalog_cache.invalidate();
                        self.history_index = None;
                        self.dirty = true;
                        close = true;
                    }
                }
                if ui.button("取消").clicked() {
                    close = true;
                }
            });
        if close || response.should_close() {
            self.close_library_action();
        }
    }
}
