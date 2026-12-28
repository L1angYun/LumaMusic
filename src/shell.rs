use super::*;
impl App {
    pub(super) fn desktop(&mut self, ui: &mut Ui, r: Rect) {
        let side = (r.width() * 0.174).clamp(174., 228.);
        let h = r.height() - 86.;
        self.sidebar(ui, rect(0., 0., side, h));
        let pad = (r.width() * 0.029).clamp(24., 52.);
        let body = rect(side + pad, 78., r.width() - side - pad * 2., h - 90.);
        self.topbar(ui, body, r);
        let x = body.left();
        let y = body.top();
        let w = body.width();
        match self.page {
            Page::Qq => {
                if let Some(a) = self.qq.show(ui, body, &self.lib.tracks, &self.lib.qq_lists) {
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
                        qqview::Action::Refresh(id) => self.qq.stage_refresh(id),
                        qqview::Action::Remove(i) => {
                            if i < self.lib.qq_lists.len() {
                                self.lib.qq_lists.remove(i);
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
                        qqview::Action::Open(url) => ui.ctx().open_url(OpenUrl::new_tab(url)),
                    }
                }
            }
            Page::Server => {
                label(ui, x, y + 20., "个人服务器", 28., 2, FG, w);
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
            Page::Report => {
                label(ui, x, y + 20., "本机年报", 28., 2, FG, w);
                if !self.lib.history.is_empty()
                    && pill(
                        ui,
                        rect(body.right() - 129., y + 2., 129., 36.),
                        Some(S::Download),
                        "导出年报",
                        false,
                    )
                {
                    if let Some(bytes) = crate::year::export(&self.lib, self.year) {
                        let dir = library::data_dir();
                        if let Some(out) = rfd::FileDialog::new()
                            .set_directory(&dir)
                            .set_file_name(format!("Luma-{}.json", self.year))
                            .add_filter("本机年报", &["json"])
                            .save_file()
                        {
                            match crate::year::save_report(&out, &dir, &bytes) {
                                Ok(()) => self.say("本机年报已导出"),
                                Err(e) => self.say(e),
                            }
                        }
                    } else {
                        self.say("所选年份暂无播放记录")
                    }
                }
                if let Some(i) = report::show(
                    ui,
                    rect(x, y + 58., w, body.height() - 60.),
                    &self.lib,
                    &mut self.year,
                ) {
                    self.start_at(i, (0..self.lib.tracks.len()).collect())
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
        self.dock(ui, rect(0., h, r.width(), 86.));
        if self.queue_open {
            let q = rect(
                r.right() - 380.,
                h - 470f32.min(h - 50.) - 10.,
                366.,
                470f32.min(h - 50.),
            );
            Area::new(Id::new("queue-overlay"))
                .order(Order::Foreground)
                .fixed_pos(q.min)
                .movable(false)
                .show(ui.ctx(), |ui| {
                    ui.set_min_size(q.size());
                    let frame = Rect::from_min_size(ui.min_rect().min, q.size());
                    ui.painter().rect(
                        frame,
                        18.,
                        PANEL,
                        Stroke::new(1_f32, pale(20)),
                        StrokeKind::Inside,
                    );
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
        if active || response.hovered() {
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
        self.nav(ui, row(105.), Page::Qq, "QQ 音乐", S::Music2);
        self.nav(
            ui,
            row(105. + sh),
            Page::Server,
            "个人服务器",
            S::CloudCloudDrive,
        );
        let y = 148. + sh * 2.;
        label(ui, 27., y - 20., "我的音乐", 12., 1, QUIET, w - 55.);
        for (n, (p, t, i)) in [
            (Page::Home, "曲库", S::Music1),
            (Page::Fav, "我喜欢", S::Favorites),
            (Page::Recent, "最近播放", S::Recent),
            (Page::Report, "本机年报", S::SoundWave),
        ]
        .into_iter()
        .enumerate()
        {
            self.nav(ui, row(y + sh * n as f32), p, t, i);
        }
        let a = y + 4. * sh + 31.;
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

    fn topbar(&mut self, ui: &mut Ui, b: Rect, r: Rect) {
        let top = ui.interact(
            rect(1., 1., r.width() - 128., 66.),
            Id::new("move"),
            Sense::click_and_drag(),
        );
        let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        if top.drag_started() {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if top.double_clicked() {
            ui.ctx()
                .send_viewport_cmd(ViewportCommand::Maximized(!maximized));
        }
        let y = 37.;
        let x = b.left();
        if matches!(
            self.page,
            Page::Home | Page::Fav | Page::Recent | Page::List(_)
        ) {
            let wide = (b.width() - 360.).clamp(236., 400.);
            let field = rect(x, y - 18., wide, 36.);
            ui.painter().rect_filled(field, 18., pale(17));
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
                if icon(ui, field.right() - 20., y, 15., S::Close1, DIM, "清空搜索") {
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
            if icon(ui, x + 12., y, 19., S::ChevronBackward, DIM, "返回曲库") {
                self.page = Page::Home;
                self.query.clear();
            }
            label(ui, x + 33., y, "曲库", 14., 1, DIM, 100.);
        }
        for (n, tip) in ["最小化", "切换最大化", "关闭"].into_iter().enumerate() {
            let c = pos2(r.right() - 107. + n as f32 * 40., y);
            let res = hit(ui, center(c.x, c.y, 36., 30.), tip);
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
                ui.painter()
                    .rect_stroke(center(c.x, c.y, 11., 11.), 2., st, StrokeKind::Inside);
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
        let t = self.track();
        let h = r.height();
        let x = r.left() + h * 0.16;
        let y = r.top();
        let tint = self
            .palette
            .iter()
            .take(3)
            .max_by(|a, b| {
                let spread = |v: &&[f32; 3]| {
                    v.iter().copied().fold(0., f32::max) - v.iter().copied().fold(1., f32::min)
                };
                spread(a).total_cmp(&spread(b))
            })
            .unwrap();
        let tone = |k: f32| {
            Color32::from_rgb(
                (24. + tint[0] * k) as u8,
                (26. + tint[1] * k) as u8,
                (33. + tint[2] * k) as u8,
            )
        };
        let mut m = Mesh::default();
        let radius = 19.;
        let mut n = 0;
        for j in 0..=36 {
            let a = (j as f32 / 36. - 0.5) * std::f32::consts::PI;
            let x = r.center().x + 0.5 * r.width() * a.sin();
            let d = (x - r.left()).min(r.right() - x);
            let dy = if d >= radius {
                0.
            } else {
                radius - (radius * radius - (radius - d).powi(2)).max(0.).sqrt()
            };
            let u = (x - r.left()) / r.width();
            m.colored_vertex(pos2(x, r.top() + dy), tone(35. + 115. * u * u));
            m.colored_vertex(pos2(x, r.bottom() - dy), tone(15. + 80. * u * u));
            if n > 0 {
                m.add_triangle(n - 2, n - 1, n);
                m.add_triangle(n, n - 1, n + 1);
            }
            n += 2;
        }
        ui.painter().add(m);
        let width = h * 0.80;
        let art = center(r.right() - h * 0.56, r.center().y, width, width);
        ui.painter().add(
            Shadow {
                offset: [0, 5],
                blur: 21,
                spread: 0,
                color: Color32::from_black_alpha(92),
            }
            .as_shape(art, 12.),
        );
        self.artwork(ui, art, 12.);
        let enter = hit(ui, r, "hero");
        if enter.clicked() {
            self.deep = true;
        }
        let playing = self.engine.is_playing();
        let sub = if playing {
            "正在播放"
        } else {
            "继续收听"
        };
        draw(ui, x + 8., y + h * 0.17, 16., S::SoundWave, pale(208));
        label(ui, x + 24., y + h * 0.17, sub, 13., 1, pale(215), 172.);
        label(
            ui,
            x,
            y + h * 0.38,
            t.title,
            (h * 0.174).clamp(28., 44.),
            2,
            WHITE,
            r.width() * 0.53,
        );
        label(
            ui,
            x,
            y + h * 0.56,
            format!("{}   ·   {}", t.artist, t.album),
            15.,
            1,
            pale(216),
            r.width() * 0.52,
        );
        let by = y + h * 0.80;
        if pill(
            ui,
            center(x + 51., by, 102., 36.),
            Some(if playing { S::PauseFill } else { S::PlayFill }),
            if playing { "暂停" } else { "播放" },
            true,
        ) {
            self.toggle()
        }
        if pill(
            ui,
            center(x + 174., by, 122., 36.),
            Some(S::ZoomInFullScreen),
            "沉浸播放",
            false,
        ) {
            self.deep = true;
        }
    }
    fn settings(&mut self, ui: &mut Ui, r: Rect) {
        let x = r.left();
        let y = r.top();
        label(ui, x, y + 20., "设置", 28., 2, FG, r.width());
        let mut steady = self.steady || self.steady_override;
        for (i, (name, desc)) in [
            ("减少动态效果", "暂停背景流动，关闭歌词弹性动画"),
            ("记录播放历史", "本地和个人服务器的播放记录仅用于本机统计"),
            (
                "稳定刷新",
                "前台跟随屏幕刷新，减少亮度闪烁。开启减少动态效果后暂停",
            ),
            ("播放记录", "清除最近播放和本机年报数据，保留曲库与歌单"),
        ]
        .into_iter()
        .enumerate()
        {
            let b = rect(x, y + 56. + i as f32 * 68., r.width(), 62.);
            ui.painter().rect_filled(b, 13., PANEL);
            label(
                ui,
                x + 22.,
                b.top() + 20.,
                name,
                16.,
                1,
                FG,
                r.width() - 160.,
            );
            label(
                ui,
                x + 22.,
                b.top() + 43.,
                desc,
                13.,
                0,
                DIM,
                r.width() - 160.,
            );
            if i == 3 {
                if pill(
                    ui,
                    center(r.right() - 65., b.center().y, 90., 32.),
                    None,
                    "清除记录",
                    false,
                ) {
                    self.clear_history = true
                }
            } else if ui
                .put(
                    center(r.right() - 51., b.center().y, 52., 32.),
                    miuix::Switch::new(match i {
                        0 => &mut self.reduced,
                        1 => &mut self.remember,
                        _ => &mut steady,
                    }),
                )
                .changed()
            {
                self.dirty = true;
                if i == 2 {
                    self.steady_override = false;
                    self.steady = steady;
                }
                if i == 1 {
                    self.history_index = None;
                }
            }
        }
        label(
            ui,
            x + 3.,
            y + 343.,
            "空格 播放或暂停    ·    左右键 快进或快退    ·    M 静音    ·    F11 全屏    ·    Esc 返回",
            13.,
            0,
            DIM,
            r.width(),
        );
        label(
            ui,
            x + 3.,
            y + 368.,
            format!("数据目录    {}", library::data_dir().display()),
            13.,
            0,
            QUIET,
            r.width(),
        );
        if pill(
            ui,
            rect(r.right() - 292., y + 1., 136., 36.),
            Some(S::Link),
            "找回文件",
            false,
        ) {
            self.find_moved();
        }
        if pill(
            ui,
            rect(r.right() - 148., y + 1., 148., 36.),
            Some(S::Import),
            "批量匹配歌词",
            false,
        ) {
            self.scan_lyrics()
        }
        label(
            ui,
            x + 206.,
            y + 405.,
            format!("图形后端    {}", self.fx.backend()),
            13.,
            0,
            DIM,
            r.width() - 212.,
        );
        if pill(
            ui,
            rect(x, y + 389., 184., 32.),
            Some(S::Link),
            concat!("Luma Music  ", env!("CARGO_PKG_VERSION")),
            false,
        ) {
            ui.ctx()
                .open_url(OpenUrl::new_tab("https://github.com/L1angYun/LumaMusic"))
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
    pub(super) fn dialog_open(&self) -> bool {
        self.menu.is_some()
            || self.new_list.is_some()
            || self.delete_list.is_some()
            || self.clear_history
            || self.updates.reviewing()
            || self.relocation.is_some()
    }

    pub(super) fn remove(&mut self, i: usize) {
        self.catalog_cache.invalidate();
        self.qq.library_changed();
        let t = self.lib.tracks.remove(i);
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
            let t = center(r.center().x, r.bottom() - 126., w, 42.);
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
        if !self.dialog_open() {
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
                        if self.current != Some(i) {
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
                    ui.label("清除后无法恢复本机年报数据。");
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
            self.menu = None;
            self.delete_list = None;
            self.new_list = None;
            self.add_to = None;
            self.clear_history = false;
        }
    }
}
