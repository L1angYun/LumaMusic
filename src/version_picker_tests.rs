use super::*;
use crate::library::QqList;
use crate::provider::{Server, tests::mock};
use std::{collections::HashMap, thread};

fn row(title: &str) -> QqSong {
    QqSong {
        title: title.into(),
        artist: "样本".into(),
        album: "原版".into(),
        duration: 148.,
        ..Default::default()
    }
}

fn local_test() -> Library {
    Library {
        qq_lists: vec![QqList::new(
            "测试".into(),
            vec![row("乙"), row("甲"), row("甲")],
        )],
        ..Default::default()
    }
}

#[test]
fn connection_detour_cannot_redirect_a_choice_to_another_duplicate() {
    let mut lib = local_test();
    let target = Target::get(&lib, 0, Some(1)).unwrap();
    assert!(target.is_current(&lib));
    lib.qq_lists[0].songs.rotate_left(1);
    assert!(!target.is_current(&lib));
    lib.qq_lists[0].songs.rotate_right(1);
    assert!(lib.qq_lists[0].set_binding(1, QqBinding::Disabled));
    assert!(!target.is_current(&lib));
    lib.qq_lists[0].set_binding(1, QqBinding::Auto);
    lib.qq_lists[0].source_id = Some(50);
    assert!(!target.is_current(&lib));
    lib.qq_lists.clear();
    assert!(!target.is_current(&lib));
}

fn picker_app(lib: Library) -> App {
    let ctx = Context::default();
    crate::design::setup(&ctx);
    let mut app = App::with_state(
        &ctx,
        visuals::Visuals::default(),
        lib,
        &[],
        Some(Capture::new(PathBuf::new(), 0, 1, false)),
    );
    app.page = Page::Qq;
    app.qq.select_list(0);
    app
}

// Hit the rendered text inside the row/button, never the private Intent.
fn frame(app: &mut App, events: Vec<Event>) -> HashMap<String, Pos2> {
    let ctx = app.ctx.clone();
    let screen = rect(0., 0., 884., 600.);
    app.poll_versions();
    let output = ctx.run(
        RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        },
        |ctx| {
            if app.page == Page::Server {
                CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                    app.desktop(ui, screen);
                });
            }
            app.version_dialog(ctx);
        },
    );
    output
        .shapes
        .into_iter()
        .filter_map(|shape| {
            let Shape::Text(t) = shape.shape else {
                return None;
            };
            let bounds = t.visual_bounding_rect();
            screen
                .intersect(shape.clip_rect)
                .expand(3.)
                .contains_rect(bounds)
                .then(|| (t.galley.text().to_owned(), bounds.center()))
        })
        .collect()
}

fn click(app: &mut App, label: &str) {
    // The first pass of a newly opened modal measures the centered area.
    frame(app, vec![]);
    let labels = frame(app, vec![]);
    let pos = *labels
        .get(label)
        .unwrap_or_else(|| panic!("missing {label} in {labels:?}"));
    let press = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(
        app,
        vec![Event::PointerMoved(pos), press(true), press(false)],
    );
}

const STUDIO: &str = "private-studio-id-729";
const LIVE: &str = "private-live-id-415";

fn search_server() -> (Server, thread::JoinHandle<HashMap<String, String>>) {
    // The first answer is deliberately the wrong edition.
    let data = serde_json::to_vec(&serde_json::json!({
        "subsonic-response": {"status":"ok", "searchResult3":{"song":[
            {"id":LIVE, "title":"甲（现场）", "artist":"样本", "album":"现场", "duration":192},
            {"id":STUDIO, "title":"甲", "artist":"样本", "album":"原版", "duration":148}
        ]}}
    }))
    .unwrap();
    mock("search3", "200 OK", data.len() as u64, data)
}

fn wait_for_response(app: &mut App) {
    let start = Instant::now();
    loop {
        app.poll_versions();
        match &app.versions.dialog.as_ref().unwrap().phase {
            Phase::Searching | Phase::Checking(..) => {}
            Phase::Found(_) | Phase::Finished(..) => return,
            Phase::Failed(error) => panic!("loopback request failed: {error}"),
            Phase::Idle => panic!("request did not start"),
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(4));
    }
}

fn assert_unchanged(app: &App) {
    assert!(!app.dirty && !app.loaded && !app.sources.song_pending());
    assert!(app.sources.ready_versions().is_empty());
    assert!((0..3).all(|i| app.lib.qq_lists[0].binding(i) == QqBinding::Auto));
}

fn results(app: &mut App, via_connect: bool) -> Server {
    if via_connect {
        app.choose_version(0, 2);
        click(app, "前往连接");
        assert_eq!(app.page, Page::Server);
        assert!(!app.versions.open());
    }
    let (server, task) = search_server();
    app.sources.connect_fixture(server.clone());
    if via_connect {
        click(app, "返回选版本");
        assert_eq!(app.page, Page::Qq);
    } else {
        app.choose_version(0, 2);
    }
    let d = app.versions.dialog.as_ref().unwrap();
    assert!(matches!(d.phase, Phase::Idle));
    assert_eq!(d.target.requested.as_ref().unwrap().0, 2);
    assert_eq!(d.query, "甲 样本");
    click(app, "查找");
    wait_for_response(app);
    assert_eq!(task.join().unwrap()["query"], "甲 样本");
    let d = app.versions.dialog.as_ref().unwrap();
    let Phase::Found(items) = &d.phase else {
        panic!("expected search results")
    };
    assert_eq!(items.len(), 2);
    assert!(items[0].exact && !items[1].exact);
    assert_eq!(d.selected, None);
    assert_unchanged(app);
    server
}

#[test]
fn returning_from_connection_and_binding_changes_only_the_requested_duplicate() {
    let mut app = picker_app(local_test());
    let server = results(&mut app, true);
    click(&mut app, "甲");
    assert_eq!(app.versions.dialog.as_ref().unwrap().selected, Some(0));
    assert_unchanged(&app);
    click(&mut app, "绑定此版本");
    assert!(!app.versions.open() && app.dirty);
    assert!(!app.loaded && !app.sources.song_pending());
    let chosen = app.lib.qq_lists[0].server_binding(2).unwrap().clone();
    assert_eq!(app.sources.version(&chosen.key).unwrap().id, STUDIO);
    // Exercise the actual serialized library format without touching LumaData.
    app.lib.settings = app.preferences();
    let saved = serde_json::to_string(&app.lib).unwrap();
    for private in [
        server.identifier(),
        "127.0.0.1",
        STUDIO,
        LIVE,
        "unit+test&only",
    ] {
        assert!(!saved.contains(private));
    }
    let restored: Library = serde_json::from_str(&saved).unwrap();
    let list = &restored.qq_lists[0];
    assert_eq!(list.songs, local_test().qq_lists[0].songs);
    assert_eq!(list.binding(0), QqBinding::Auto);
    assert_eq!(list.binding(1), QqBinding::Auto);
    assert_eq!(list.server_binding(2), Some(&chosen));

    app.page = Page::Server;
    click(&mut app, "清空账号");
    assert!(app.sources.server_id().is_none());
    assert!(app.sources.version(&chosen.key).is_none());
    assert_eq!(app.lib.qq_lists[0].server_binding(2), Some(&chosen));
}

#[test]
fn a_mismatch_needs_two_clicks_and_switching_rows_revokes_confirmation() {
    let mut app = picker_app(local_test());
    results(&mut app, false);
    click(&mut app, "甲（现场）");
    click(&mut app, "核对差异");
    assert!(app.versions.dialog.as_ref().unwrap().checked);
    assert_unchanged(&app);
    click(&mut app, "甲");
    click(&mut app, "甲（现场）");
    assert!(!app.versions.dialog.as_ref().unwrap().checked);
    click(&mut app, "核对差异");
    assert_unchanged(&app);
    click(&mut app, "确认绑定");
    assert!(!app.versions.open() && app.dirty);
    let list = &app.lib.qq_lists[0];
    assert_eq!(list.binding(1), QqBinding::Auto);
    let chosen = list.server_binding(2).unwrap();
    assert_eq!(chosen.duration_ms, 192_000);
    assert_eq!(app.sources.version(&chosen.key).unwrap().id, LIVE);
    assert!(!app.loaded && !app.sources.song_pending());
}

#[test]
fn cancelling_after_review_leaves_no_selection_for_the_next_opening() {
    let mut app = picker_app(local_test());
    results(&mut app, false);
    click(&mut app, "甲（现场）");
    click(&mut app, "核对差异");
    click(&mut app, "取消");
    assert!(!app.versions.open());
    assert_unchanged(&app);
    app.choose_version(0, 1);
    let d = app.versions.dialog.as_ref().unwrap();
    assert!(matches!(d.phase, Phase::Idle) && d.selected.is_none() && !d.checked);
    assert_eq!(d.target.requested.as_ref().unwrap().0, 1);
}

#[test]
fn disconnect_or_same_address_account_change_invalidates_the_open_picker() {
    for disconnect in [true, false] {
        let mut app = picker_app(local_test());
        let server = results(&mut app, false);
        click(&mut app, "甲");
        if disconnect {
            app.sources = Default::default();
        } else {
            let next = Server::new(server.identifier(), "another-account").unwrap();
            assert_eq!(next.identifier(), server.identifier());
            app.sources.connect_fixture(next);
        }
        // A change between the frame's poll and its save must be rejected too.
        let mut dialog = app.versions.dialog.take().unwrap();
        assert_eq!(dialog.selected, Some(0));
        assert!(app.save_version(&mut dialog, 0).is_err());
        app.versions.dialog = Some(dialog);
        app.poll_versions();
        assert!(!app.versions.open());
        assert_unchanged(&app);
    }
}

#[test]
fn after_reconnect_verify_duplicates_once_and_leave_a_changed_recording_unconfirmed() {
    let mut app = picker_app(local_test());
    let (server, task) = search_server();
    app.sources.connect_fixture(server.clone());
    let original = Song {
        id: STUDIO.into(),
        title: "甲".into(),
        artist: "样本".into(),
        album: "原版".into(),
        duration: 148.,
    };
    let exact = app.sources.register_version(original).unwrap();
    let mut stale = exact.clone();
    stale.duration_ms += 1000;
    let list = &mut app.lib.qq_lists[0];
    for (row, binding) in [&stale, &exact, &exact].into_iter().enumerate() {
        assert!(list.set_binding(row, QqBinding::Server(binding.clone())));
    }
    let before = serde_json::to_value(&app.lib).unwrap();
    app.sources.connect_fixture(server);
    assert!(app.sources.version(&exact.key).is_none());
    app.restore_versions(0);
    assert!(matches!(
        app.versions.dialog.as_ref().unwrap().phase,
        Phase::Idle
    ));
    click(&mut app, "开始核对");
    wait_for_response(&mut app);
    assert_eq!(task.join().unwrap()["query"], "甲 样本");
    assert!(matches!(
        app.versions.dialog.as_ref().unwrap().phase,
        Phase::Finished(2, 1)
    ));
    click(&mut app, "完成");
    assert!(!app.versions.open());
    assert!(app.sources.ready_versions().contains(&exact));
    assert!(!app.sources.ready_versions().contains(&stale));
    assert_eq!(app.sources.version(&exact.key).unwrap().id, STUDIO);
    assert_eq!(serde_json::to_value(&app.lib).unwrap(), before);
    assert!(!app.dirty && !app.loaded && !app.sources.song_pending());
}
