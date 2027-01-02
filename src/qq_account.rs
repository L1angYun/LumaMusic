//! Only the current explicit sign-in attempt can install a session.
use super::*;
use crate::qq_native::{self as native, CancellationToken, LoginMethod, Stage};

const NAME_NOTICE: &str = "登录已验证，昵称暂时不可用";

enum Reply {
    Status(Stage),
    Login(Result<native::Authenticated, String>),
    Mine(Result<native::Directory, String>),
    Daily(Result<library::QqList, String>),
}

#[derive(Default)]
enum Progress {
    #[default]
    Waiting,
    Code(TextureHandle),
    Confirm,
    Exchange,
    Profile,
}

fn scan_hint(method: Option<LoginMethod>) -> &'static str {
    match method {
        Some(LoginMethod::Music) => "请用手机 QQ 音乐 App 的「扫一扫」扫码并确认",
        Some(LoginMethod::Qq) => "使用手机 QQ 扫一扫，在手机上确认",
        Some(LoginMethod::Wechat) => "使用微信扫一扫，在手机上确认",
        None => "请在手机上扫码并确认",
    }
}

#[derive(Default)]
pub(super) struct Account {
    open: bool,
    #[cfg(windows)]
    saved: bool,
    name: Option<String>,
    attempt: Option<(CancellationToken, Receiver<Reply>)>,
    method: Option<LoginMethod>,
    progress: Progress,
    message: Option<String>,
    mine: Option<native::Directory>,
}
impl Account {
    #[cfg(windows)]
    pub(super) fn restore_saved(&mut self, ctx: &Context) {
        let mut store = crate::qq_grant::LoginStore::default();
        if !store.exists() {
            let _ = store.import_legacy_core();
        }
        self.saved = store.exists();
        if self.saved {
            self.begin(ctx, Job::Restore);
        }
    }
    pub(super) fn visible(&self) -> bool {
        self.open
    }
    pub(super) fn open(&mut self) {
        self.open = true;
    }
    pub(super) fn show_daily(&mut self, ctx: &Context) {
        self.open();
        if self.name.is_some() {
            self.begin(ctx, Job::Daily);
        }
    }
    pub(super) fn show_playlists(&mut self, ctx: &Context) {
        self.open();
        if self.name.is_some() {
            self.begin(ctx, Job::Mine);
        }
    }
    fn stop(&mut self) {
        if let Some((cancel, _)) = self.attempt.take() {
            cancel.cancel();
        }
        self.method = None;
        self.progress = Progress::Waiting;
    }
    fn set_stage(&mut self, ctx: &Context, stage: Stage) {
        self.progress = match stage {
            Stage::Code(img) => {
                let pixels = ColorImage::from_rgba_unmultiplied(
                    [img.width() as usize, img.height() as usize],
                    img.as_raw(),
                );
                Progress::Code(crate::design::texture_image(
                    ctx,
                    "qq-sign-in",
                    pixels,
                    TextureOptions::NEAREST,
                ))
            }
            Stage::Confirm => Progress::Confirm,
            Stage::Exchange => Progress::Exchange,
            Stage::Profile => Progress::Profile,
        };
    }
    fn status_text(&self) -> &'static str {
        match self.progress {
            Progress::Code(_) => scan_hint(self.method),
            Progress::Confirm => "已扫码，请在手机上确认登录",
            Progress::Exchange => "正在接收登录结果…",
            Progress::Profile => "正在核验账号资料…",
            Progress::Waiting if self.method.is_some() => "正在获取二维码…",
            Progress::Waiting if self.name.is_none() => "正在验证已保存登录…",
            Progress::Waiting => "正在读取你的歌单…",
        }
    }
    fn connected(&mut self, name: String) {
        self.message = (name == native::FALLBACK_NAME).then(|| NAME_NOTICE.to_owned());
        self.name = Some(name);
    }
    pub(super) fn close(&mut self) {
        self.stop();
        self.open = false;
        self.mine = None;
        self.message = None;
    }
    fn receive(&mut self) -> Option<Reply> {
        let (_, rx) = self.attempt.as_ref()?;
        match rx.try_recv() {
            Ok(r) => Some(r),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.stop();
                self.message = Some("连接已中断，请重试".into());
                None
            }
        }
    }
    fn begin(&mut self, ctx: &Context, job: Job) {
        self.stop();
        self.message = None;
        self.mine = None;
        let (tx, rx) = mpsc::channel();
        let cancel = CancellationToken::new();
        self.attempt = Some((cancel.clone(), rx));
        if let Job::Login(method) = job {
            self.method = Some(method);
        }
        let ctx = ctx.clone();
        let spawn = std::thread::Builder::new()
            .name("Luma account".into())
            .spawn(move || {
                if cancel.is_cancelled() {
                    return;
                }
                let result = match job {
                    Job::Login(method) => Reply::Login(native::login(method, &cancel, |stage| {
                        if !cancel.is_cancelled() && tx.send(Reply::Status(stage)).is_ok() {
                            ctx.request_repaint();
                        }
                    })),
                    #[cfg(windows)]
                    Job::Restore => Reply::Login(native::restore_login(&cancel)),
                    Job::Mine => Reply::Mine(native::mine()),
                    Job::Daily => Reply::Daily(native::daily()),
                };
                if !cancel.is_cancelled() && tx.send(result).is_ok() {
                    ctx.request_repaint();
                }
            });
        if spawn.is_err() {
            self.stop();
            self.message = Some("暂时无法启动连接，请重试".into());
        }
    }
}
impl Drop for Account {
    fn drop(&mut self) {
        self.stop();
    }
}
#[derive(Clone, Copy)]
enum Job {
    #[cfg(windows)]
    Restore,
    Login(LoginMethod),
    Mine,
    Daily,
}
enum Choice {
    #[cfg(windows)]
    Remember,
    #[cfg(windows)]
    Forget,
    Start(Job),
    Close,
    Disconnect,
    List(i64, String),
    Cancel,
}
impl App {
    pub(super) fn poll_account(&mut self, ctx: &Context) {
        while let Some(reply) = self.account.receive() {
            if !matches!(reply, Reply::Status(_)) {
                self.account.stop();
            }
            match reply {
                Reply::Status(stage) => self.account.set_stage(ctx, stage),
                Reply::Login(result) => match result.and_then(native::Authenticated::connect) {
                    Ok(name) => {
                        self.qq.set_account(Some(name.clone()));
                        self.account.connected(name);
                    }
                    Err(reason) => self.account.message = Some(reason),
                },
                Reply::Mine(Ok(lists)) => self.account.mine = Some(lists),
                Reply::Daily(Ok(list)) => {
                    self.account.close();
                    self.page = Page::Qq;
                    self.deep = false;
                    self.qq.open_daily(list);
                }
                Reply::Mine(Err(e)) | Reply::Daily(Err(e)) => self.account.message = Some(e),
            }
        }
        if self.account.attempt.is_some() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }
    pub(super) fn account_window(&mut self, ctx: &Context) {
        if !self.account.open {
            return;
        }
        let mut choice = None;
        let response = Modal::new(Id::new("qq-account"))
            .frame(
                Frame::window(&ctx.style())
                    .inner_margin(24.)
                    .corner_radius(22.),
            )
            .show(ctx, |ui| {
                choice = account_body(ui, &self.account);
                self.qq_window_chrome(ui);
            });
        if response.should_close() {
            choice = Some(Choice::Close)
        }
        match choice {
            Some(Choice::Close) => self.account.close(),
            Some(Choice::Cancel) => self.account.stop(),
            Some(Choice::Start(job)) if self.capture.is_none() => self.account.begin(ctx, job),
            Some(Choice::List(id, title)) => {
                self.account.close();
                self.page = Page::Qq;
                self.deep = false;
                self.qq.open_personal(id, title);
            }
            #[cfg(windows)]
            Some(Choice::Remember) if self.capture.is_none() => match native::remember_login() {
                Ok(()) => {
                    self.account.saved = true;
                    self.account.message = None;
                }
                Err(reason) => self.account.message = Some(reason),
            },
            #[cfg(windows)]
            Some(Choice::Forget) if self.capture.is_none() => {
                match crate::qq_grant::LoginStore::default().forget() {
                    Ok(()) => {
                        self.account.saved = false;
                        self.account.message = None;
                    }
                    Err(reason) => self.account.message = Some(reason),
                }
            }
            Some(Choice::Disconnect) => {
                #[cfg(windows)]
                let removed =
                    !self.account.saved || crate::qq_grant::LoginStore::default().forget().is_ok();
                self.account.close();
                self.account.name = None;
                self.qq.set_account(None);
                self.leave_qq();
                native::disconnect();
                #[cfg(windows)]
                {
                    self.account.saved = !removed;
                    if !removed {
                        self.account.open();
                        self.account.message=Some("已退出本次登录，但本机授权未能清除。请在下次启动前点「移除已保存登录」。".into());
                        return;
                    }
                }
                self.say("已退出本次 QQ 音乐登录");
            }
            _ => return,
        }
        ctx.request_repaint();
    }
}
fn account_body(ui: &mut Ui, a: &Account) -> Option<Choice> {
    let mut choice = None;
    let w = 362.;
    ui.set_width(w);
    ui.spacing_mut().item_spacing = vec2(8., 12.);
    let (_, header) = ui.allocate_space(vec2(w, 34.));
    super::shell::dialog_drag(ui, header);
    let c = header.center().y;
    let green = SERVICE_MINT;
    draw(ui, header.left() + 12., c, 23., S::MusicNote, green);
    label(
        ui,
        header.left() + 37.,
        c,
        a.name.as_deref().unwrap_or("登录 QQ 音乐"),
        TYPE_SECTION,
        WEIGHT_BOLD,
        FG,
        w - 77.,
    );
    if icon(ui, header.right() - 12., c, 17., S::Close, DIM, "关闭") {
        choice = Some(Choice::Close)
    }
    let text = |s: &str| {
        RichText::new(s)
            .font(font(TYPE_UI, WEIGHT_REGULAR))
            .color(DIM)
    };
    let button = |ui: &mut Ui, s: &str, primary: bool| {
        let (_, r) = ui.allocate_space(vec2(w, 41.));
        pill(ui, r, None, s, primary)
    };
    if a.attempt.is_some() {
        ui.vertical_centered(|ui| {
            if let Progress::Code(qr) = &a.progress {
                Frame::new()
                    .fill(Color32::WHITE)
                    .inner_margin(10.)
                    .corner_radius(12.)
                    .show(ui, |ui| {
                        ui.add(egui::Image::new((qr.id(), Vec2::splat(185.))));
                    });
            } else {
                ui.add_space(12.);
                ui.spinner();
            }
            ui.label(text(a.status_text()));
        });
        if button(ui, "取消", false) {
            choice = Some(Choice::Cancel);
        }
    } else if a.name.is_some() {
        if button(ui, "每日推荐", true) {
            choice = Some(Choice::Start(Job::Daily));
        }
        if let Some(directory) = &a.mine {
            let lists = &directory.lists;
            if lists.is_empty() {
                ui.label(text("当前账号没有可读取的歌单"));
            } else {
                ui.horizontal(|ui| {
                    ui.label(text(if directory.partial {
                        "已加载部分歌单"
                    } else {
                        "我创建和收藏的歌单"
                    }));
                    if directory.partial && ui.button(text("重新加载")).clicked() {
                        choice = Some(Choice::Start(Job::Mine));
                    }
                });
                ScrollArea::vertical().max_height(226.).show_rows(
                    ui,
                    34.,
                    lists.len(),
                    |ui, rows| {
                        for i in rows {
                            let (id, name) = &lists[i];
                            let (_, row) = ui.allocate_space(vec2(ui.available_width(), 34.));
                            let response = hit(ui, row, ("my-list", *id));
                            if response.hovered() || response.has_focus() {
                                ui.painter().rect_filled(row, 9., pale(18));
                            }
                            if response.has_focus() {
                                focus_ring(ui, row, 9.);
                            }
                            label(
                                ui,
                                row.left() + 8.,
                                row.center().y,
                                name,
                                TYPE_ROW,
                                WEIGHT_MEDIUM,
                                FG,
                                row.width() - 35.,
                            );
                            draw(
                                ui,
                                row.right() - 14.,
                                row.center().y,
                                13.,
                                S::ChevronForward,
                                DIM,
                            );
                            if response.clicked() {
                                choice = Some(Choice::List(*id, name.clone()));
                            }
                        }
                    },
                );
            }
        } else if button(ui, "我的歌单", false) {
            choice = Some(Choice::Start(Job::Mine));
        }
        let (_, footer) = ui.allocate_space(vec2(w, CONTROL_HEIGHT_COMPACT));
        #[cfg(windows)]
        {
            let keep_w = 186.;
            let keep_r = rect(footer.left(), footer.top(), keep_w, CONTROL_HEIGHT_COMPACT);
            if a.saved {
                if pill_response(ui, keep_r, None, "关闭保持登录", false).clicked() {
                    choice = Some(Choice::Forget);
                }
            } else if pill_response(ui, keep_r, None, "在此电脑保持登录", false)
                .on_hover_text("由当前 Windows 用户保护，下次启动时自动验证")
                .clicked()
            {
                choice = Some(Choice::Remember);
            }
            let out_r = rect(
                footer.right() - 104.,
                footer.top(),
                104.,
                CONTROL_HEIGHT_COMPACT,
            );
            let out = hit(ui, out_r, "qq-disconnect");
            let hot = out.hovered() || out.has_focus();
            ui.painter().rect_filled(
                out_r,
                CONTROL_HEIGHT_COMPACT * 0.5,
                CLOSE_RED.gamma_multiply(if hot { 0.24 } else { 0.14 }),
            );
            if out.has_focus() {
                focus_ring(ui, out_r, CONTROL_HEIGHT_COMPACT * 0.5);
            }
            txt(
                ui,
                out_r.center(),
                Align2::CENTER_CENTER,
                "退出登录",
                TYPE_UI,
                WEIGHT_MEDIUM,
                if hot { WHITE } else { HEART },
                96.,
            );
            if out.clicked() {
                choice = Some(Choice::Disconnect);
            }
        }
        #[cfg(not(windows))]
        if pill(ui, footer, None, "退出登录", false) {
            choice = Some(Choice::Disconnect);
        }
    } else {
        ui.label(text(
            "扫码后可读取你的歌单和每日推荐。播放音质以账号权益和曲目实际支持为准。",
        ));
        #[cfg(windows)]
        if a.saved {
            if button(ui, "使用已保存登录", true) {
                choice = Some(Choice::Start(Job::Restore));
            }
            if button(ui, "移除已保存登录", false) {
                choice = Some(Choice::Forget);
            }
            if let Some(error) = &a.message {
                ui.label(text(error).color(WARNING));
            }
            return choice;
        }
        if button(ui, "QQ 音乐 App 扫码", true) {
            choice = Some(Choice::Start(Job::Login(LoginMethod::Music)));
        }
        if button(ui, "QQ 扫码登录", false) {
            choice = Some(Choice::Start(Job::Login(LoginMethod::Qq)));
        }
        if button(ui, "微信扫码登录", false) {
            choice = Some(Choice::Start(Job::Login(LoginMethod::Wechat)));
        }
        ui.label(text(
            "Luma 是第三方客户端。请核对手机上的授权提示。默认退出应用后需重新登录。",
        ));
    }
    if let Some(message) = &a.message {
        let color = if message == NAME_NOTICE { DIM } else { WARNING };
        ui.label(text(message).color(color));
    }
    choice
}

#[cfg(test)]
mod tests {
    use super::*;

    fn modal_app() -> App {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        App::with_state(
            &ctx,
            visuals::Visuals::default(),
            Library::default(),
            &[],
            Some(Capture::new(PathBuf::new(), 0, 1, false)),
        )
    }

    fn modal_screen() -> Rect {
        rect(0., 0., 940., 720.)
    }

    // Keep the shell in the render pass. A second, empty shell modal can steal
    // Escape or clicks even when the intended QQ dialog looks correct.
    fn modal_output(app: &mut App, events: Vec<Event>, maximized: bool) -> FullOutput {
        let screen = modal_screen();
        let mut input = RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        input
            .viewports
            .get_mut(&ViewportId::ROOT)
            .unwrap()
            .maximized = Some(maximized);
        app.ctx.clone().run(input, |ctx| {
            CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                app.overlays(ui, screen);
            });
            app.qq_options(ctx);
            app.account_window(ctx);
        })
    }

    fn modal_frame(app: &mut App, events: Vec<Event>) -> Vec<(String, Pos2)> {
        let local = app.new_list.is_some();
        let screen = modal_screen();
        let output = modal_output(app, events, false);
        let labels: Vec<_> = output
            .shapes
            .into_iter()
            .filter_map(|shape| {
                let Shape::Text(t) = shape.shape else {
                    return None;
                };
                let bounds = t.visual_bounding_rect();
                screen
                    .intersect(shape.clip_rect)
                    .intersects(bounds)
                    .then(|| (t.galley.text().to_owned(), bounds.center()))
            })
            .collect();
        if !local {
            assert!(
                !labels.iter().any(|(text, _)| text == "取消"),
                "unexpected shell modal over QQ: {labels:?}"
            );
        }
        labels
    }

    fn modal_labels(app: &mut App) -> Vec<(String, Pos2)> {
        // Let egui measure the newly opened area and settle modal focus.
        modal_frame(app, vec![]);
        modal_frame(app, vec![]);
        modal_frame(app, vec![])
    }

    fn modal_label(labels: &[(String, Pos2)], title: &str) -> Pos2 {
        let mut matches = labels.iter().filter(|(text, _)| text == title);
        let pos = matches
            .next()
            .unwrap_or_else(|| panic!("missing {title} in {labels:?}"))
            .1;
        assert!(matches.next().is_none(), "duplicate {title} in {labels:?}");
        pos
    }

    fn modal_click(app: &mut App, pos: Pos2) {
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        modal_frame(
            app,
            vec![Event::PointerMoved(pos), button(true), button(false)],
        );
    }

    fn modal_escape(app: &mut App) {
        for pressed in [true, false] {
            modal_frame(
                app,
                vec![Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
            );
        }
    }

    fn window_gesture(
        app: &mut App,
        start: Pos2,
        delta: Vec2,
        maximized: bool,
    ) -> Vec<ViewportCommand> {
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let end = start + delta;
        let name = app.account.name.clone();
        let mut commands = Vec::new();
        // A drag-only handle may start on press, whereas a click-and-drag
        // region waits for movement. Keep the output from every input frame.
        for event in [
            Event::PointerMoved(start),
            button(start, true),
            Event::PointerMoved(end),
            button(end, false),
        ] {
            let mut output = modal_output(app, vec![event], maximized);
            let root = output.viewport_output.get_mut(&ViewportId::ROOT).unwrap();
            commands.append(&mut root.commands);
            assert!(
                app.account.visible(),
                "window gesture closed the dialog at {start:?}"
            );
            assert_eq!(app.account.name, name);
            assert!(app.account.attempt.is_none() && !app.deck.options);
        }
        commands
    }

    #[test]
    fn title_double_click_toggles_window_size_once_above_the_login_dialog() {
        for maximized in [false, true] {
            let mut app = modal_app();
            app.account.open();
            modal_labels(&mut app);
            let title = pos2(600., 37.);
            assert!(window_gesture(&mut app, title, Vec2::ZERO, maximized).is_empty());
            let commands = window_gesture(&mut app, title, Vec2::ZERO, maximized);
            assert!(
                matches!(commands.as_slice(), [ViewportCommand::Maximized(next)] if *next != maximized),
                "double click with maximized={maximized}: {commands:?}"
            );
        }
    }

    #[test]
    fn window_drag_and_buttons_work_over_both_account_dialogs() {
        let mut app = modal_app();
        let right = modal_screen().right();
        for nickname in [None, Some("示例昵称")] {
            if let Some(name) = nickname {
                app.account.connected(name.into());
                app.qq.set_account(app.account.name.clone());
            }
            app.account.open();
            let labels = modal_labels(&mut app);
            let title = nickname.unwrap_or("登录 QQ 音乐");
            let header = modal_label(&labels, title);
            for start in [pos2(600., 37.), header] {
                let commands = window_gesture(&mut app, start, vec2(24., 10.), false);
                assert!(
                    matches!(commands.as_slice(), [ViewportCommand::StartDrag]),
                    "{title} drag at {start:?}: {commands:?}"
                );
            }

            let mut click = |offset, maximized| {
                window_gesture(&mut app, pos2(right - offset, 37.), Vec2::ZERO, maximized)
            };
            let commands = click(107., false);
            assert!(
                matches!(commands.as_slice(), [ViewportCommand::Minimized(true)]),
                "{title} minimize: {commands:?}"
            );
            let commands = click(67., false);
            assert!(
                matches!(commands.as_slice(), [ViewportCommand::Maximized(true)]),
                "{title} maximize: {commands:?}"
            );
            let commands = click(67., true);
            assert!(
                matches!(commands.as_slice(), [ViewportCommand::Maximized(false)]),
                "{title} restore: {commands:?}"
            );
            let commands = click(27., false);
            assert!(
                matches!(commands.as_slice(), [ViewportCommand::Close]),
                "{title} close: {commands:?}"
            );
            // There is no native window consuming Close. Only Escape should
            // dismiss the account modal in this headless frame sequence.
            modal_label(&modal_labels(&mut app), title);
            modal_escape(&mut app);
            assert!(!app.account.visible());
        }
    }

    #[test]
    fn quality_defaults_and_timing_button_do_not_open_the_login_or_touch_the_network_in_capture() {
        let mut app = modal_app();
        app.deck.options = true;
        let settings = modal_labels(&mut app);
        modal_label(&settings, "播放音质");
        assert!(!settings.iter().any(|(name, _)| name.contains("AMLL")));
        modal_escape(&mut app);
        app.deck.track = Some(Track::default());
        app.deck.options = true;
        let settings = modal_labels(&mut app);
        modal_click(&mut app, modal_label(&settings, "查找逐字 · AMLL"));
        assert!(!app.dialog_open());
        assert!(!app.deck.words_loading());
        assert!(app.lines.is_empty());
    }

    #[test]
    fn quality_and_signed_in_account_reopen_without_an_empty_shell_modal() {
        let mut app = modal_app();
        app.account.connected("示例昵称".into());
        app.qq.set_account(app.account.name.clone());
        app.deck.track = Some(Track::default());

        for _ in 0..3 {
            app.deck.options = true;
            let quality = modal_labels(&mut app);
            modal_label(&quality, "播放音质与歌词");
            modal_label(&quality, "暂无同步歌词");
            modal_label(&quality, "查找逐字 · AMLL");
            modal_click(&mut app, modal_label(&quality, "QQ 音乐账号"));
            assert!(app.account.visible() && !app.deck.options);
            let account = modal_labels(&mut app);
            modal_label(&account, "示例昵称");
            modal_label(&account, "我的歌单");
            assert!(!account.iter().any(|(name, _)| name.starts_with("播放音质")));
            modal_escape(&mut app);
            assert!(!app.account.visible() && !app.dialog_open());

            app.account.open();
            modal_label(&modal_labels(&mut app), "每日推荐");
            modal_escape(&mut app);
            assert!(!app.account.visible() && !app.dialog_open());

            app.deck.options = true;
            modal_label(&modal_labels(&mut app), "播放音质与歌词");
            // If both flags are set, the account owns Escape until it closes.
            app.account.open();
            let account = modal_labels(&mut app);
            modal_label(&account, "示例昵称");
            assert!(!account.iter().any(|(name, _)| name.starts_with("播放音质")));
            modal_escape(&mut app);
            assert!(!app.account.visible() && app.deck.options);
            modal_label(&modal_labels(&mut app), "播放音质与歌词");
            modal_escape(&mut app);
            assert!(!app.deck.options && !app.dialog_open());
        }

        app.new_list = Some(String::new());
        let local = modal_labels(&mut app);
        modal_label(&local, "新建歌单");
        modal_click(&mut app, modal_label(&local, "取消"));
        assert!(app.new_list.is_none() && !app.dialog_open());
        assert!(app.lib.playlists.is_empty());
    }

    #[test]
    fn music_app_button_precedes_and_dispatches_separately_from_qq_and_wechat() {
        let ctx = Context::default();
        let mut fonts = FontDefinitions::default();
        let fallback = fonts.families[&FontFamily::Proportional].clone();
        for name in ["Bold", "Medium"] {
            fonts
                .families
                .insert(FontFamily::Name(name.into()), fallback.clone());
        }
        ctx.set_fonts(fonts);
        let account = Account::default();
        let frame = |events| {
            let mut choice = None;
            let input = RawInput {
                screen_rect: Some(rect(0., 0., 480., 560.)),
                events,
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    choice = account_body(ui, &account);
                });
            });
            (output, choice)
        };
        let (output, _) = frame(vec![]);
        let mut y = 0.;
        for (label, method) in [
            ("QQ 音乐 App 扫码", LoginMethod::Music),
            ("QQ 扫码登录", LoginMethod::Qq),
            ("微信扫码登录", LoginMethod::Wechat),
        ] {
            let pos = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == label => {
                        Some(t.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .expect("missing scan button");
            assert!(pos.y > y);
            y = pos.y;
            let click = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            let (_, choice) = frame(vec![Event::PointerMoved(pos), click(true), click(false)]);
            assert!(matches!(choice, Some(Choice::Start(Job::Login(m))) if m == method));
        }
    }

    #[test]
    fn scan_progress_releases_the_image_and_resets_on_cancel() {
        let ctx = Context::default();
        let mut account = Account::default();
        for (stage, expected) in [
            (Stage::Confirm, "已扫码，请在手机上确认登录"),
            (Stage::Exchange, "正在接收登录结果…"),
            (Stage::Profile, "正在核验账号资料…"),
        ] {
            account.method = Some(LoginMethod::Music);
            account.set_stage(&ctx, Stage::Code(::image::RgbaImage::new(1, 1)));
            assert!(account.status_text().contains("手机 QQ 音乐 App"));
            account.set_stage(&ctx, stage);
            assert!(!matches!(account.progress, Progress::Code(_)));
            assert_eq!(account.status_text(), expected);
            account.stop();
            assert!(matches!(account.progress, Progress::Waiting));
            assert!(account.method.is_none());
        }
    }

    #[test]
    fn verified_login_with_unavailable_nickname_keeps_signed_in_actions() {
        let mut account = Account::default();
        account.connected(native::FALLBACK_NAME.into());
        assert_eq!(account.name.as_deref(), Some(native::FALLBACK_NAME));
        assert_eq!(account.message.as_deref(), Some(NAME_NOTICE));
        account.connected("示例昵称".into());
        assert!(account.message.is_none());
    }

    #[test]
    fn closing_a_login_revokes_the_channel_and_discards_late_notifications() {
        let mut account = Account::default();
        account.open();
        assert!(account.attempt.is_none());
        let token = CancellationToken::new();
        let (tx, rx) = mpsc::channel();
        account.attempt = Some((token.clone(), rx));
        account.method = Some(LoginMethod::Qq);
        account.close();
        assert!(token.is_cancelled());
        assert!(tx.send(Reply::Status(Stage::Confirm)).is_err());
        assert!(account.receive().is_none() && !account.visible());
    }
}
