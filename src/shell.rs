use super::*;

const TITLE_Y: f32 = 37.;
const NAV_ICON: f32 = 22.;
const NAV_TEXT: f32 = 44.;

fn desktop_regions(r: Rect) -> (Rect, Rect) {
    let side = (r.width() * 0.174).clamp(174., 228.);
    let pad = (r.width() * 0.029).clamp(24., 52.);
    // The page runs to the bottom edge so the floating dock has real content
    // behind it. The sidebar stops above the dock so its settings row stays
    // reachable.
    let body = rect(
        side + pad,
        78.,
        r.width() - side - pad * 2.,
        r.height() - 86.,
    );
    (rect(0., 0., side, r.height() - 104.), body)
}

struct SidebarLayout {
    services: Rect,
    library: Rect,
    playlists: Rect,
    settings: Rect,
    stride: f32,
}

impl SidebarLayout {
    fn new(r: Rect) -> Self {
        // Tighten section gaps before taking space from the scrollable lists.
        let room = ((r.height() - 504.) / 160.).clamp(0., 1.);
        // Below the 600pt design floor (small work areas such as 1366x768 at
        // 150%) rows and the brand offset compress further, so the playlist
        // entry still fits between navigation and Settings without overlap.
        let tight = ((456. - r.height()) / 48.).clamp(0., 1.);
        let stride = (38. + 4. * room - 6. * tight).round();
        let gap = (34. + 8. * room).round();
        let row = |y| rect(r.left() + 12., y, r.width() - 24., stride - 2.);
        let services = row(r.top() + (96. + 8. * room - 12. * tight).round());
        let library = row(services.top() + 2. * stride + gap);
        let settings = row(r.bottom() - stride - 12.);
        let playlists = Rect::from_min_max(
            library.min + vec2(0., 3. * stride + gap),
            settings.right_top() - vec2(0., 10.),
        );
        Self {
            services,
            library,
            playlists,
            settings,
            stride,
        }
    }
}

fn library_actions(body: Rect, right: f32) -> (Rect, Rect) {
    let add = rect(right - 298., TITLE_Y - 18., 108., 36.);
    let width = (body.width() * 0.48)
        .clamp(306., 416.)
        .min(add.left() - body.left() - 48.);
    (rect(body.left(), TITLE_Y - 18., width, 36.), add)
}

fn home_regions(body: Rect) -> (Rect, Rect) {
    // Leave three complete song rows at the minimum window size. Tall, narrow
    // windows should grow the list instead of pushing the sleeve into the text.
    let height = (body.height() * 0.30 + 32.).clamp(156., 274.);
    let banner = rect(
        body.left(),
        body.top(),
        body.width(),
        height.min(body.width() * 0.31).round(),
    );
    let mut list = body;
    list.min.y = banner.bottom() + (banner.height() * 0.10).clamp(16., 24.);
    (banner, list)
}

struct HeroLayout {
    play: Rect,
    enter: Rect,
    cover: Rect,
    text_width: f32,
}

impl HeroLayout {
    fn new(r: Rect) -> Self {
        let pad = (r.height() * 0.16).clamp(26., 44.);
        let x = r.left() + pad;
        let by = r.top() + r.height() * 0.79;
        let side = (r.height() * 0.8).min(r.width() * 0.28);
        let cover = center(r.right() - pad - 0.91 * side, r.center().y, side, side);
        Self {
            play: center(x + 51., by, 102., 36.),
            enter: center(x + 176., by, 124., 36.),
            cover,
            text_width: (cover.left() - x - 0.22 * side).min(r.width() * 0.62),
        }
    }
}

fn hero_label(
    ui: &mut Ui,
    at: Pos2,
    text: &str,
    size: f32,
    weight: u8,
    color: Color32,
    max: f32,
) -> f32 {
    let line = LabelLayout::single_line(ui, text, size, weight, color, max);
    let width = line.width();
    if line.elided() {
        let id = ui.make_persistent_id(("hero-text", at.x as i32, at.y as i32));
        let bounds = rect(at.x, at.y - size * 0.6, width, size * 1.2);
        ui.interact(bounds, id, Sense::hover()).on_hover_text(text);
    }
    line.paint(ui, at, Align2::LEFT_CENTER, color);
    width
}

fn focus_outline(ui: &Ui, r: Rect, radius: f32) {
    crate::design::focus_ring(ui, r, radius);
}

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
        let (sidebar, body) = desktop_regions(r);
        let h = sidebar.bottom();
        let island = super::player::dock_island(r);
        let field = Rect::from_min_max(
            pos2(
                (island.left() - DOCK_GLASS_MARGIN).max(r.left()),
                (r.bottom() - DOCK_GLASS_FIELD).max(r.top()),
            ),
            pos2(
                (island.right() + DOCK_GLASS_MARGIN).min(r.right()),
                r.bottom(),
            ),
        );
        let has_background = self.background.is_some();
        let bg_id = self.background.as_ref().map_or(0, |b| b.id());
        let queue_rect = (self.queue_open && ui.is_enabled()).then(|| {
            // A compact window still needs room above the queue for the
            // title-bar actions, including Close and Maximize.
            let height = (h - 86.).min(470.);
            rect(r.right() - 380., h - height - 10., 366., height)
        });
        let canvas = std::sync::Arc::new(miuix::backdrop::LayerBackdrop::new(Id::new(
            "luma-glass-canvas",
        )));
        let source = std::sync::Arc::new(miuix::backdrop::LayerBackdrop::new(Id::new(
            "luma-dock-glass",
        )));
        let queue_source = (queue_rect.is_some() && self.glass).then(|| {
            std::sync::Arc::new(miuix::backdrop::LayerBackdrop::new(Id::new(
                "luma-queue-glass",
            )))
        });
        // A soft album-coloured underlay gives the dock glass a single ambient
        // wash across the full width when no custom background is set.
        let mut underlay: Vec<Shape> = Vec::new();
        if !has_background {
            underlay.push(Shape::Mesh(super::player::dock_ambient(
                ui.ctx(),
                field,
                island,
                &self.palette,
            )));
        }
        let palette_copy = self.palette;
        let paint_page = |ui: &mut Ui| {
            // Record the opaque canvas behind every panel: the picture plus
            // its scrim, or the flat ink surface. The shapes are drawn here,
            // so the dock's own recording captures them as well.
            canvas.record(ui, r, |ui| {
                if let Some(background) = self.background.as_ref() {
                    background.paint(ui, r);
                    ui.painter().rect_filled(r, 0., background_scrim());
                } else {
                    ui.painter().rect_filled(r, 0., BASE);
                }
            });
            crate::glass::publish_canvas(ui.ctx(), canvas.clone(), has_background, r, bg_id);
            let (top, mid, bottom) = if has_background {
                (
                    translucent(
                        PANEL.blend(ACC.gamma_multiply(0.025)),
                        BACKGROUND_SIDEBAR_TOP,
                    ),
                    translucent(BASE.blend(pale(5)), BACKGROUND_SIDEBAR_BOTTOM),
                    Color32::TRANSPARENT,
                )
            } else {
                (
                    PANEL.blend(ACC.gamma_multiply(0.025)),
                    BASE.blend(pale(4)),
                    BASE,
                )
            };
            // Smooth vertical transition all the way down into the lower ambient
            // field so there is no abrupt rectangular edge above the dock.
            let seam = (sidebar.bottom() - 28.).max(0.);
            gradient(ui, rect(0., 0., sidebar.width(), seam), top, mid, true);
            gradient(
                ui,
                rect(0., seam, sidebar.width(), (r.height() - seam).max(1.)),
                mid,
                bottom,
                true,
            );
            // Subtle vertical hairline divider fading smoothly before the dock.
            let px = 1. / ui.pixels_per_point();
            gradient(
                ui,
                rect(sidebar.width() - px, 0., px, seam),
                pale(14),
                pale(9),
                true,
            );
            gradient(
                ui,
                rect(sidebar.width() - px, seam, px, 64.),
                pale(9),
                Color32::TRANSPARENT,
                true,
            );
            self.sidebar(ui, sidebar);
            self.topbar(ui, body, r);
            let x = body.left();
            let y = body.top();
            let w = body.width();
            match self.page {
                Page::Qq => {
                    self.qq
                        .set_playback(self.deck.current_mid(), self.engine.is_playing());
                    self.qq.server_ready(self.sources.ready_versions());
                    let current = self.selected_track().is_some();
                    if let Some(a) = self.qq.show(
                        ui,
                        body,
                        &self.lib.tracks,
                        &self.lib.qq_lists,
                        self.glass,
                        self.reduced,
                        has_background,
                        current,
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
                            qqview::Action::OnlineSong { songs, slot } => {
                                self.start_qq(songs, slot)
                            }
                            qqview::Action::Account => self.account.open(),
                            qqview::Action::AddToQueue { song, next } => {
                                self.queue_qq_song(song, next)
                            }
                            qqview::Action::Favorite(song) => self.save_qq_like(song, false),
                            qqview::Action::MyPlaylists => self.account.show_playlists(ui.ctx()),
                            qqview::Action::Daily => self.account.show_daily(ui.ctx()),
                            qqview::Action::Browse(target, title) => {
                                self.qq.open_works(target, title)
                            }
                            qqview::Action::Quality => self.deck.options = true,
                        }
                    }
                    if self.page == Page::Qq
                        && let Some(banner) = self.qq.take_hero()
                    {
                        self.hero(ui, banner);
                    }
                }
                Page::Server => {
                    page_title(ui, x, y, "个人服务器", w);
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
                        let (banner, tracks) = home_regions(body);
                        self.hero(ui, banner);
                        list = tracks;
                    }
                    self.catalog(ui, list);
                }
            }
        };
        if let (Some(q_source), Some(q_rect)) = (queue_source.as_ref(), queue_rect) {
            let q_band = q_rect.expand(QUEUE_GLASS_CAPTURE_PAD).intersect(r);
            let mut q_underlay = Vec::new();
            if !has_background {
                let p0 = palette_copy[0];
                let p1 = palette_copy[1];
                let top_tint = Color32::from_rgb(
                    (BASE.r() as f32 + p0[0] * 78.).min(255.) as u8,
                    (BASE.g() as f32 + p0[1] * 78.).min(255.) as u8,
                    (BASE.b() as f32 + p0[2] * 92.).min(255.) as u8,
                );
                let bot_tint = Color32::from_rgb(
                    (BASE.r() as f32 + p1[0] * 42.).min(255.) as u8,
                    (BASE.g() as f32 + p1[1] * 42.).min(255.) as u8,
                    (BASE.b() as f32 + p1[2] * 56.).min(255.) as u8,
                );
                let mut m = Mesh::default();
                m.colored_vertex(q_band.left_top(), top_tint);
                m.colored_vertex(q_band.right_top(), top_tint);
                m.colored_vertex(q_band.right_bottom(), bot_tint);
                m.colored_vertex(q_band.left_bottom(), bot_tint);
                m.add_triangle(0, 1, 2);
                m.add_triangle(0, 2, 3);
                q_underlay.push(Shape::Mesh(std::sync::Arc::new(m)));
            }
            q_source.record_with_underlay(ui, q_band, q_underlay, |ui| {
                source.record_with_underlay(ui, field, underlay, paint_page);
            });
        } else {
            source.record_with_underlay(ui, field, underlay, paint_page);
        }
        self.dock(ui, r, Some(source.as_ref()));
        if let (true, Some(q)) = (self.queue_open && ui.is_enabled(), queue_rect) {
            Area::new(Id::new("queue-overlay"))
                .order(Order::Foreground)
                .fixed_pos(q.min)
                .movable(false)
                .show(ui.ctx(), |ui| {
                    ui.set_min_size(q.size());
                    let frame = Rect::from_min_size(ui.min_rect().min, q.size());
                    if self.glass {
                        crate::glass::overlay_live(
                            ui,
                            frame,
                            RADIUS_PANEL,
                            queue_source.as_deref(),
                            if self.reduced { 0. } else { 0.48 },
                        );
                    } else {
                        ui.painter().rect(
                            frame,
                            RADIUS_PANEL,
                            PANEL,
                            Stroke::new(1_f32, pale(20)),
                            StrokeKind::Inside,
                        );
                    }
                    self.queue_view(ui, frame.shrink(QUEUE_PADDING));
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
    fn nav_background(&self, ui: &Ui, response: &Response, active: bool) {
        let r = response.rect;
        let radius = 11.;
        if active {
            let fill = ACC.gamma_multiply(0.14);
            if self.glass {
                crate::glass::plane(ui, r, radius, fill, if self.reduced { 0. } else { 0.28 });
            } else {
                ui.painter().rect_filled(r, radius, fill);
            }
            // Shape and weight still identify the page with colour turned down.
            ui.painter()
                .rect_filled(center(r.left() + 5., r.center().y, 3., 16.), 1.5, ACC);
        }
        let hover = if self.reduced {
            f32::from(response.hovered())
        } else {
            ui.ctx().animate_bool_with_time(
                response.id.with("hover"),
                response.hovered(),
                MOTION_FAST,
            )
        };
        let alpha = if response.is_pointer_button_down_on() {
            25
        } else {
            (hover * 15.).round() as u8
        };
        if alpha > 0 {
            ui.painter().rect_filled(r, radius, pale(alpha));
        }
        if response.has_focus() {
            focus_outline(ui, r, radius);
        }
    }

    fn nav(&mut self, ui: &mut Ui, r: Rect, page: Page, s: &str, i: S) {
        let active = page == self.page;
        let response = hit(ui, r, ("nav", page));
        response.widget_info(|| {
            WidgetInfo::selected(WidgetType::Button, response.enabled(), active, s)
        });
        let playlist = matches!(page, Page::List(_));
        if playlist && response.gained_focus() {
            ui.scroll_to_rect(r, None);
        }
        self.nav_background(ui, &response, active);
        let hot = response.hovered() || response.has_focus();
        let col = if active {
            ACC
        } else if hot {
            FG
        } else if playlist {
            DIM
        } else {
            FG.gamma_multiply(0.86)
        };
        let icon_color = if page == Page::Qq {
            SERVICE_MINT
        } else if active || hot {
            col
        } else {
            DIM
        };
        let y = r.center().y;
        draw(ui, r.left() + NAV_ICON, y, 19., i, icon_color);
        let line = LabelLayout::single_line(
            ui,
            s,
            if playlist { 14. } else { 15. },
            u8::from(active),
            col,
            r.width() - NAV_TEXT - 10.,
        );
        let response = if line.elided() {
            response.on_hover_text(s)
        } else {
            response
        };
        line.paint(ui, pos2(r.left() + NAV_TEXT, y), Align2::LEFT_CENTER, col);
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
        let layout = SidebarLayout::new(r);
        let left = layout.services.left();
        brand(ui, pos2(left + NAV_ICON, TITLE_Y));
        label(
            ui,
            left + NAV_TEXT,
            TITLE_Y,
            "Luma Music",
            if r.width() < 192. { 16. } else { 18. },
            WEIGHT_BOLD,
            FG,
            r.width() - 66.,
        );
        for (first, name) in [
            (layout.services, "音乐服务"),
            (layout.library, "我的音乐"),
            (layout.playlists, "我的歌单"),
        ] {
            label(
                ui,
                left + 12.,
                first.top() - 18.,
                name,
                TYPE_NOTE,
                WEIGHT_MEDIUM,
                QUIET,
                90.,
            );
        }
        let row = |first: Rect, n: usize| first.translate(vec2(0., layout.stride * n as f32));
        self.nav(ui, layout.services, Page::Qq, "QQ 音乐", S::MusicNote);
        self.nav(
            ui,
            row(layout.services, 1),
            Page::Server,
            "个人服务器",
            S::Cloud,
        );
        for (n, (p, t, i)) in [
            (Page::Home, "曲库", S::Music),
            (Page::Fav, "我喜欢", S::Favorites),
            (Page::Recent, "最近播放", S::ClockFill),
        ]
        .into_iter()
        .enumerate()
        {
            self.nav(ui, row(layout.library, n), p, t, i);
        }

        let list = layout.playlists;
        let empty = self.lib.playlists.is_empty();
        let create = if empty {
            let r = Rect::from_min_size(list.min, layout.services.size());
            let add = hit(ui, r, "sidebar-create");
            add.widget_info(|| WidgetInfo::labeled(WidgetType::Button, add.enabled(), "新建歌单"));
            self.nav_background(ui, &add, false);
            let tint = if add.hovered() || add.has_focus() {
                FG
            } else {
                DIM
            };
            draw(ui, left + NAV_ICON, r.center().y, 18., S::Add, tint);
            label(
                ui,
                left + NAV_TEXT,
                r.center().y,
                "新建歌单",
                TYPE_UI,
                WEIGHT_REGULAR,
                tint,
                r.width() - NAV_TEXT - 10.,
            );
            add.clicked()
        } else {
            icon(
                ui,
                list.right() - 18.,
                list.top() - 18.,
                17.,
                S::Add,
                DIM,
                "新建歌单",
            )
        };
        if create {
            self.new_list = Some(String::new());
            self.add_to = None;
        }
        if !empty && list.is_positive() {
            ui.scope_builder(UiBuilder::new().max_rect(list), |ui| {
                ui.set_clip_rect(list.intersect(ui.clip_rect()));
                ui.spacing_mut().item_spacing.y = 2.;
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
        self.nav(ui, layout.settings, Page::Settings, "设置", S::Settings);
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
            self.window_buttons(ui, r, r.top() + TITLE_Y, maximized);
        }
        ui.set_clip_rect(old_clip);
    }

    fn library_search(&mut self, ui: &mut Ui, field: Rect) {
        let id = Id::new("search");
        let y = field.center().y;
        let hot = ui.rect_contains_pointer(field);
        let fill = pale(if hot { 19 } else { 13 });
        if self.glass {
            crate::glass::surface(
                ui,
                "library-search",
                field,
                18.,
                fill,
                if self.reduced { 0. } else { 0.28 },
            );
        } else {
            ui.painter().rect_filled(field, 18., fill);
        }
        // The icon, padding and shortcut focus the same field, without
        // introducing a second Tab stop or covering the clear button.
        let surface = ui
            .interact(field, id.with("surface"), Sense::CLICK)
            .on_hover_cursor(CursorIcon::Text);
        let rejected = qqview::reject_key_paste(ui, id);
        let trailing = if self.query.is_empty() { 62. } else { 40. };
        let edit = Rect::from_min_max(
            field.left_top() + vec2(38., 0.),
            field.right_bottom() - vec2(trailing, 0.),
        );
        let resp = ui.place(
            edit,
            TextEdit::singleline(&mut self.query)
                .id(id)
                .font(font(TYPE_UI, WEIGHT_REGULAR))
                .text_color(FG)
                .hint_text(RichText::new("搜索曲库，按回车搜 QQ 音乐").color(DIM))
                .frame(false)
                .vertical_align(Align::Center)
                .margin(Margin::ZERO)
                .min_size(edit.size())
                .desired_width(edit.width()),
        );
        if surface.clicked() {
            resp.request_focus();
        }
        if rejected || (resp.changed() && qqview::contains_key(&self.query)) {
            zeroize::Zeroize::zeroize(&mut self.query);
            TextEdit::store_state(ui.ctx(), resp.id, Default::default());
            self.say(qqview::KEY_WARNING);
        } else if !self.query.is_empty() {
            if icon(
                ui,
                field.right() - 20.,
                y,
                18.,
                S::SearchBoxClear,
                DIM,
                "清空搜索",
            ) {
                self.query.clear();
                resp.request_focus();
            } else if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                self.page = Page::Qq;
                self.qq.submit(ui.ctx(), self.query.clone());
            }
        } else if !resp.has_focus() {
            let key = center(field.right() - 32., y, 44., 22.);
            ui.painter().rect(
                key,
                6.,
                pale(12),
                Stroke::new(1. / ui.pixels_per_point(), pale(22)),
                StrokeKind::Inside,
            );
            txt(
                ui,
                key.center(),
                Align2::CENTER_CENTER,
                "Ctrl K",
                TYPE_TINY,
                WEIGHT_MEDIUM,
                DIM,
                40.,
            );
        }
        let tint = if resp.has_focus() {
            focus_outline(ui, field, 18.);
            ACC
        } else if hot {
            FG
        } else {
            DIM
        };
        draw(ui, field.left() + 20., y, 18., S::Search, tint);
    }

    fn topbar(&mut self, ui: &mut Ui, b: Rect, r: Rect) {
        let modal = self.account.visible() || self.deck.options;
        if !modal {
            self.title_drag(ui, rect(1., 1., r.width() - 128., 66.), Id::new("move"));
        }
        let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        let y = TITLE_Y;
        let x = b.left();
        if matches!(
            self.page,
            Page::Home | Page::Fav | Page::Recent | Page::List(_)
        ) {
            let (field, add) = library_actions(b, r.right());
            if !modal {
                window_drag::exclude(field.expand(3.));
                window_drag::exclude(rect(add.left() - 4., y - 22., 164., 44.));
            }
            self.library_search(ui, field);
            let files = pill_response(ui, add, Some(S::Add), "添加音乐", false);
            files.widget_info(|| {
                WidgetInfo::labeled(WidgetType::Button, files.enabled(), "添加音乐文件")
            });
            if files.on_hover_text("添加音乐文件  Ctrl+O").clicked() {
                self.pick(false)
            }
            if icon(
                ui,
                add.left() + 130.,
                y,
                20.,
                S::AddFolder,
                DIM,
                "添加文件夹",
            ) {
                self.pick(true)
            }
        } else {
            let back = rect(x - 6., y - 18., 82., 36.);
            if !modal {
                window_drag::exclude(back.expand(3.));
            }
            let button = hit(ui, back, "back-to-library");
            button.widget_info(|| {
                WidgetInfo::labeled(WidgetType::Button, button.enabled(), "返回曲库")
            });
            let tint = if button.hovered() || button.has_focus() {
                ui.painter().rect_filled(back, 18., pale(16));
                FG
            } else {
                DIM
            };
            if button.has_focus() {
                focus_outline(ui, back, 18.);
            }
            draw(ui, x + 12., y, 18., S::ChevronBackward, tint);
            label(ui, x + 28., y, "曲库", TYPE_UI, WEIGHT_MEDIUM, tint, 40.);
            if button.on_hover_text("返回曲库").clicked() {
                self.page = Page::Home;
                self.query.clear();
            }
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
            res.widget_info(|| WidgetInfo::labeled(WidgetType::Button, res.enabled(), tip));
            if res.hovered() {
                ui.painter()
                    .rect_filled(res.rect, 7., if n == 2 { CLOSE_RED } else { pale(24) });
            }
            if res.has_focus() {
                focus_outline(ui, res.rect, 7.);
            }
            let st = Stroke::new(
                1.35_f32,
                if res.hovered() || res.has_focus() {
                    FG
                } else {
                    DIM
                },
            );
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
        let HeroLayout {
            play,
            enter,
            cover,
            text_width,
        } = HeroLayout::new(r);
        let x = play.left();
        let y = r.top();
        let by = play.center().y;
        let mut lenses = crate::scenes::Lenses::new(ui, r, self.glass, self.reduced);
        lenses.add(enter, 18., 0.06);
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
        let side = cover.width();
        let target = Rect::from_min_max(cover.min, cover.max + vec2(0.41 * side, 0.));
        let response = hit(ui, target, "hero-cover");
        response.widget_info(|| {
            WidgetInfo::labeled(
                WidgetType::Button,
                response.enabled(),
                format!("打开沉浸播放，{}", t.title),
            )
        });
        let hover = if self.reduced {
            0.
        } else {
            ui.ctx().animate_bool_with_time_and_easing(
                response.id,
                response.hovered() || response.has_focus(),
                MOTION_STANDARD,
                |x| x * x * (3. - 2. * x),
            )
        };
        crate::vinyl::draw_disc(
            ui,
            cover.center() + vec2(side * 0.41, 0.),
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
            if response.has_focus() {
                focus_outline(ui, art, radius);
            }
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
        let status = if playing { ACC } else { pale(202) };
        draw(ui, x + 8., y + h * 0.15, 16., S::SoundWave, status);
        label(
            ui,
            x + 23.,
            y + h * 0.15,
            sub,
            TYPE_META,
            WEIGHT_MEDIUM,
            status,
            172.,
        );
        hero_label(
            ui,
            pos2(x, y + h * 0.36),
            &t.title,
            (h * 0.18).clamp(28., 42.),
            2,
            WHITE,
            text_width,
        );
        let meta_y = y + h * 0.56;
        let album = t.album.trim();
        let mut album_x = x;
        if !t.artist.trim().is_empty() {
            let limit = if album.is_empty() {
                text_width
            } else {
                text_width * 0.60
            };
            let width = hero_label(ui, pos2(x, meta_y), &t.artist, 15., 1, pale(230), limit);
            if !album.is_empty() {
                ui.painter()
                    .circle_filled(pos2(x + width + 11., meta_y), 1.4, pale(132));
                album_x += width + 22.;
            }
        }
        if !album.is_empty() {
            hero_label(
                ui,
                pos2(album_x, meta_y),
                album,
                15.,
                0,
                pale(188),
                x + text_width - album_x,
            );
        }
        let toggle_label = if playing { "暂停" } else { "播放" };
        let toggle = pill_response(
            ui,
            play,
            Some(if playing { S::PauseFill } else { S::PlayFill }),
            toggle_label,
            true,
        );
        toggle.widget_info(|| {
            WidgetInfo::labeled(WidgetType::Button, toggle.enabled(), toggle_label)
        });
        if toggle.clicked() {
            self.toggle();
        }
        let action = hit(ui, enter, "hero-immersive");
        action
            .widget_info(|| WidgetInfo::labeled(WidgetType::Button, action.enabled(), "沉浸播放"));
        let tint = match (
            self.glass && self.fx.supports_lenses(),
            action.hovered() || action.has_focus(),
        ) {
            (true, false) => 12,
            (true, true) => 34,
            (false, false) => 29,
            (false, true) => 45,
        };
        ui.painter().rect_filled(enter, 18., pale(tint));
        if action.has_focus() {
            focus_outline(ui, enter, 18.);
        }
        draw(ui, enter.left() + 29., by, 17., S::ZoomInFullScreen, FG);
        label(
            ui,
            enter.left() + 44.,
            by,
            "沉浸播放",
            TYPE_UI,
            WEIGHT_MEDIUM,
            FG,
            78.,
        );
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
                .layout_no_wrap(s.into(), font(TYPE_UI, WEIGHT_MEDIUM), FG)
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
            if self.glass {
                crate::glass::plane(
                    ui,
                    t,
                    21.,
                    Color32::from_rgba_unmultiplied(36, 42, 54, 232),
                    if self.reduced { 0. } else { 0.35 },
                );
            } else {
                ui.painter().rect(
                    t,
                    21.,
                    NOTICE,
                    Stroke::new(1_f32, pale(30)),
                    StrokeKind::Inside,
                );
            }
            txt(
                ui,
                t.center(),
                Align2::CENTER_CENTER,
                s,
                TYPE_UI,
                WEIGHT_MEDIUM,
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
                    .fill(WINDOW)
                    .stroke(Stroke::new(1_f32, pale(WINDOW_EDGE_ALPHA)))
                    .inner_margin(22.)
                    .corner_radius(18.),
            )
            .show(ui.ctx(), |ui| {
                let w = 338.;
                ui.set_width(w);
                ui.spacing_mut().item_spacing.y = 4.;
                let heading = |ui: &mut Ui, title: &str, subtitle: Option<&str>| {
                    let (_, title_r) = ui.allocate_space(vec2(w, 26.));
                    label(
                        ui,
                        title_r.left(),
                        title_r.center().y,
                        title,
                        TYPE_SECTION,
                        WEIGHT_BOLD,
                        FG,
                        w,
                    );
                    if let Some(sub) = subtitle
                        && !sub.trim().is_empty()
                    {
                        let (_, sub_r) = ui.allocate_space(vec2(w, 20.));
                        label(
                            ui,
                            sub_r.left(),
                            sub_r.center().y,
                            sub,
                            TYPE_META,
                            WEIGHT_REGULAR,
                            DIM,
                            w,
                        );
                    }
                    ui.add_space(6.);
                };
                if let Some(i) = self.menu {
                    let t = self.lib.tracks[i].clone();
                    heading(ui, &t.title, Some(&t.artist));
                    ui.separator();
                    ui.add_space(2.);
                    if menu_item(ui, w, Some(S::PlayFill), "下一首播放", false, false).clicked()
                    {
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
                    if menu_item(ui, w, Some(S::Search), "在线查找歌词…", false, false).clicked()
                    {
                        self.find_lyrics(i);
                        close = true;
                    }
                    if menu_item(ui, w, Some(S::Edit), "编辑歌词与校时…", false, false).clicked()
                    {
                        self.edit_lyrics(i);
                        close = true;
                    }
                    if menu_item(ui, w, Some(S::Link), "关联歌词文件…", false, false).clicked()
                    {
                        self.link_lyrics(i);
                        close = true;
                    }
                    if t.lyric_file.is_some()
                        && menu_item(ui, w, Some(S::Close), "取消歌词关联", false, false).clicked()
                    {
                        self.lib.tracks[i].lyric_file = None;
                        self.dirty = true;
                        if self.current == Some(i) {
                            self.load_art(ui.ctx());
                        }
                        close = true;
                    }
                    if menu_item(ui, w, Some(S::MusicNote), "在 QQ 音乐中搜索", false, false)
                        .clicked()
                    {
                        self.page = Page::Qq;
                        self.deep = false;
                        self.queue_open = false;
                        self.qq.submit(ui.ctx(), t.title.clone());
                        close = true;
                    }
                    ui.add_space(4.);
                    ui.separator();
                    ui.add_space(4.);
                    ui.label(
                        RichText::new("添加到歌单")
                            .font(font(TYPE_META, WEIGHT_MEDIUM))
                            .color(QUIET),
                    );
                    if !self.lib.playlists.is_empty() {
                        ScrollArea::vertical().max_height(132.).show(ui, |ui| {
                            for (n, p) in self.lib.playlists.iter_mut().enumerate() {
                                let has = p.paths.contains(&t.path);
                                if ui
                                    .push_id(n, |ui| {
                                        menu_item(
                                            ui,
                                            w - 8.,
                                            Some(S::Playlist),
                                            &p.name,
                                            has,
                                            false,
                                        )
                                    })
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
                    }
                    if menu_item(ui, w, Some(S::Add), "新建歌单…", false, false).clicked() {
                        self.new_list = Some(String::new());
                        self.add_to = Some(i);
                        self.menu = None;
                    }
                    ui.add_space(4.);
                    ui.separator();
                    ui.add_space(2.);
                    if menu_item(
                        ui,
                        w,
                        Some(S::Delete),
                        "从曲库移除（保留本地文件）",
                        false,
                        true,
                    )
                    .clicked()
                    {
                        self.remove(i);
                        close = true;
                    }
                    ui.add_space(8.);
                    let (_, cancel_r) = ui.allocate_space(vec2(w, CONTROL_HEIGHT));
                    if pill(ui, cancel_r, None, "取消", false) {
                        close = true;
                    }
                } else if let Some(name) = self.new_list.as_mut() {
                    heading(ui, "新建歌单", Some("输入名称创建本地歌单"));
                    let (_, field_r) = ui.allocate_space(vec2(w, INPUT_HEIGHT_COMPACT));
                    ui.painter().rect(
                        field_r,
                        RADIUS_ROW,
                        CONTROL,
                        Stroke::new(1_f32, pale(22)),
                        StrokeKind::Inside,
                    );
                    let resp = ui.place(
                        field_r.shrink2(vec2(12., 0.)),
                        TextEdit::singleline(name)
                            .hint_text(RichText::new("歌单名称").color(QUIET))
                            .font(font(TYPE_INPUT, WEIGHT_REGULAR))
                            .text_color(FG)
                            .frame(false)
                            .vertical_align(Align::Center)
                            .char_limit(60)
                            .desired_width(field_r.width() - 24.),
                    );
                    if resp.has_focus() {
                        focus_outline(ui, field_r, RADIUS_ROW);
                    }
                    if !resp.lost_focus() {
                        resp.request_focus();
                    }
                    ui.add_space(12.);
                    let (_, row_r) = ui.allocate_space(vec2(w, CONTROL_HEIGHT));
                    let half = (w - 10.) * 0.5;
                    if pill(
                        ui,
                        rect(row_r.left(), row_r.top(), half, CONTROL_HEIGHT),
                        None,
                        "取消",
                        false,
                    ) {
                        close = true;
                    }
                    let ready = !name.trim().is_empty();
                    let create_r = rect(row_r.right() - half, row_r.top(), half, CONTROL_HEIGHT);
                    let create_clicked = if ready {
                        pill(ui, create_r, None, "创建", true)
                    } else {
                        ui.painter()
                            .rect_filled(create_r, CONTROL_HEIGHT * 0.5, pale(14));
                        txt(
                            ui,
                            create_r.center(),
                            Align2::CENTER_CENTER,
                            "创建",
                            TYPE_UI,
                            WEIGHT_MEDIUM,
                            QUIET,
                            half - 8.,
                        );
                        false
                    };
                    if (create_clicked || ui.input(|i| i.key_pressed(Key::Enter))) && ready {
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
                    heading(
                        ui,
                        "删除歌单？",
                        Some(&format!(
                            "将移除「{}」，歌曲文件会保留。",
                            self.lib.playlists[i].name
                        )),
                    );
                    ui.add_space(8.);
                    let (_, row_r) = ui.allocate_space(vec2(w, CONTROL_HEIGHT));
                    let half = (w - 10.) * 0.5;
                    if pill(
                        ui,
                        rect(row_r.left(), row_r.top(), half, CONTROL_HEIGHT),
                        None,
                        "取消",
                        false,
                    ) {
                        close = true;
                    }
                    let confirm_r = rect(row_r.right() - half, row_r.top(), half, CONTROL_HEIGHT);
                    let confirm = hit(ui, confirm_r, "confirm-delete-list");
                    let bg = if confirm.hovered() || confirm.has_focus() {
                        CLOSE_RED.lerp_to_gamma(WHITE, 0.14)
                    } else {
                        CLOSE_RED
                    };
                    ui.painter()
                        .rect_filled(confirm_r, CONTROL_HEIGHT * 0.5, bg);
                    if confirm.has_focus() {
                        focus_outline(ui, confirm_r, CONTROL_HEIGHT * 0.5);
                    }
                    txt(
                        ui,
                        confirm_r.center(),
                        Align2::CENTER_CENTER,
                        "确认删除",
                        TYPE_UI,
                        WEIGHT_MEDIUM,
                        WHITE,
                        half - 8.,
                    );
                    if confirm.clicked() {
                        self.lib.playlists.remove(i);
                        self.catalog_cache.invalidate();
                        self.page = Page::Home;
                        self.dirty = true;
                        close = true;
                    }
                } else if self.clear_history {
                    heading(ui, "清除本机播放记录？", Some("清除后无法恢复播放记录。"));
                    ui.add_space(8.);
                    let (_, row_r) = ui.allocate_space(vec2(w, CONTROL_HEIGHT));
                    let half = (w - 10.) * 0.5;
                    if pill(
                        ui,
                        rect(row_r.left(), row_r.top(), half, CONTROL_HEIGHT),
                        None,
                        "取消",
                        false,
                    ) {
                        close = true;
                    }
                    let confirm_r = rect(row_r.right() - half, row_r.top(), half, CONTROL_HEIGHT);
                    let confirm = hit(ui, confirm_r, "confirm-clear-history");
                    let bg = if confirm.hovered() || confirm.has_focus() {
                        CLOSE_RED.lerp_to_gamma(WHITE, 0.14)
                    } else {
                        CLOSE_RED
                    };
                    ui.painter()
                        .rect_filled(confirm_r, CONTROL_HEIGHT * 0.5, bg);
                    if confirm.has_focus() {
                        focus_outline(ui, confirm_r, CONTROL_HEIGHT * 0.5);
                    }
                    txt(
                        ui,
                        confirm_r.center(),
                        Align2::CENTER_CENTER,
                        "确认清除",
                        TYPE_UI,
                        WEIGHT_MEDIUM,
                        WHITE,
                        half - 8.,
                    );
                    if confirm.clicked() {
                        self.lib.history.clear();
                        self.lib.remote_titles.clear();
                        self.catalog_cache.invalidate();
                        self.history_index = None;
                        self.dirty = true;
                        close = true;
                    }
                }
            });
        if close || response.should_close() {
            self.close_library_action();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_sidebar_keeps_playlists_between_navigation_and_settings() {
        for h in [512., 540., 600., 620., 700., 760., 790., 1080.] {
            let (sidebar, _) = desktop_regions(rect(0., 0., 884., h));
            let nav = SidebarLayout::new(sidebar);
            assert!(nav.services.top() > 67.);
            assert!(nav.services.height() >= 30.);
            assert!(nav.library.top() - 18. > nav.services.bottom() + nav.stride + 14.);
            let create = center(
                nav.playlists.right() - 18.,
                nav.playlists.top() - 18.,
                29.,
                29.,
            );
            let recent = nav.library.translate(vec2(0., 2. * nav.stride));
            assert!(!recent.intersects(create) && !create.intersects(nav.playlists));
            assert!(nav.playlists.height() >= 34.);
            if h >= 600. {
                assert!(nav.playlists.height() >= 2. * 36.);
            }
            assert!(nav.playlists.bottom() < nav.settings.top());
            assert!(sidebar.contains_rect(nav.settings));
        }
    }

    #[test]
    fn library_controls_leave_drag_space_and_clear_the_sleeve_at_all_aspects() {
        for width in [884., 1024., 1230., 1920.] {
            for height in [600., 790., 1080., 1400.] {
                let (_, body) = desktop_regions(rect(0., 0., width, height));
                let (field, add) = library_actions(body, width);
                assert!(field.width() >= 306.);
                assert!(field.right() + 48. <= add.left());
                assert!(add.left() + 130. + 16. < width - 128.);
                let (banner, tracks) = home_regions(body);
                assert!(tracks.height() >= 240.);
                let layout = HeroLayout::new(banner);
                let cover = layout.cover;
                let lifted_left = cover.left() - cover.width() * 0.055;
                assert!(banner.contains_rect(layout.play) && banner.contains_rect(layout.enter));
                assert!(layout.play.right() + 10. <= layout.enter.left());
                assert!(layout.enter.right() + 16. < lifted_left);
                assert!(layout.play.left() + layout.text_width + 16. < lifted_left);
                assert!(cover.right() + cover.width() * 0.41 < banner.right());
            }
        }
    }
}
