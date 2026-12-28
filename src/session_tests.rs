use super::*;
use crate::provider::tests::{listener, respond};
use serde_json::json;
use std::thread;

fn song() -> Song {
    Song {
        id: "private-id-4382".into(),
        title: "回环样本".into(),
        artist: "测试".into(),
        album: String::new(),
        duration: 3.,
    }
}

fn isolated(lib: Library) -> App {
    isolated_with_args(lib, &[])
}

fn isolated_with_args(lib: Library, args: &[String]) -> App {
    App::with_state(
        &Context::default(),
        visuals::Visuals::default(),
        lib,
        args,
        Some(Capture::new(PathBuf::new(), 0, 1, false)),
    )
}

#[test]
fn scene_rate_is_portable_and_diagnostic_choices_are_transient() {
    let mut app = isolated(Library::default());
    assert_eq!(app.scene_fps, 60);
    for rate in [0, 30, 60, 120, 73] {
        app.scene_fps = rate;
        app.pure = true;
        let settings = app.preferences();
        app = isolated(Library {
            settings,
            ..Default::default()
        });
        assert_eq!(app.scene_fps, if rate == 73 { 60 } else { rate });
        assert!(!app.pure);
    }
    let diag = isolated_with_args(
        Library::default(),
        &["--mode", "8", "--pure", "--scene-fps", "120"].map(str::to_owned),
    );
    assert!(diag.pure && diag.deep);
    assert_eq!(diag.scene_fps, 120);
}

#[test]
fn hidden_controls_give_escape_priority_and_leave_queue_and_album_usable() {
    fn press(app: &mut App, key: Key, modifiers: Modifiers) {
        let events = [true, false]
            .map(|pressed| Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            })
            .to_vec();
        let _ = app.ctx.clone().run(
            RawInput {
                events,
                modifiers,
                ..Default::default()
            },
            |ctx| app.shortcuts(ctx),
        );
    }
    let mut app = isolated(Library::default());
    app.mode = 8;
    press(&mut app, Key::H, Modifiers::NONE);
    assert!(!app.pure);
    app.deep = true;
    app.full = true;
    press(&mut app, Key::H, Modifiers::SHIFT);
    assert!(!app.pure);
    press(&mut app, Key::H, Modifiers::NONE);
    assert!(app.pure);
    press(&mut app, Key::Escape, Modifiers::NONE);
    assert!(app.deep && app.full && !app.pure);
    press(&mut app, Key::H, Modifiers::NONE);
    press(&mut app, Key::J, Modifiers::COMMAND);
    assert!(app.queue_open && !app.pure);
    press(&mut app, Key::H, Modifiers::NONE);
    assert!(app.queue_open && !app.pure);
    press(&mut app, Key::Escape, Modifiers::NONE);
    app.mode = 0;
    press(&mut app, Key::H, Modifiers::NONE);
    assert!(app.full && app.deep && !app.pure && !app.queue_open);
}

#[test]
fn legacy_scene_ids_keep_their_defaults_and_all_ten_scenes_round_trip() {
    for mode in 0..=3 {
        let app = isolated(Library {
            settings: json!({"mode": mode}),
            ..Default::default()
        });
        assert_eq!((app.mode, app.glass, app.intensity), (mode, true, 1.));
    }
    let mut app = isolated(Library::default());
    for mode in 0_usize..=9 {
        let expected = (mode, mode.is_multiple_of(2), mode as f32 / 8.);
        (app.mode, app.glass, app.intensity) = expected;
        app.lib.settings = app.preferences();
        app = isolated(app.lib);
        assert_eq!((app.mode, app.glass, app.intensity), expected);
    }
}

#[test]
fn invalid_saved_scenes_reset_and_intensity_stays_in_range() {
    for (settings, expected) in [
        (json!({"mode": 10, "intensity": -1}), 0.),
        (json!({"mode": u64::MAX, "intensity": 2}), 1.5),
        (json!({"mode": -1, "intensity": f64::MAX}), 1.),
        (json!({"mode": "9", "intensity": "0", "glass": "false"}), 1.),
    ] {
        let app = isolated(Library {
            settings,
            ..Default::default()
        });
        assert_eq!((app.mode, app.glass, app.intensity), (0, true, expected));
    }
}

#[test]
fn snapshot_scene_overrides_leave_the_saved_session_untouched() {
    let settings = json!({"mode": 2, "glass": true, "intensity": 0.5});
    for (mode, level, expected) in [("9", "1.25", (9, 1.25)), ("10", "NaN", (0, 1.))] {
        let args = [
            "--snapshot",
            "unused",
            "--mode",
            mode,
            "--no-glass",
            "--intensity",
            level,
        ];
        let mut app = isolated_with_args(
            Library {
                settings: settings.clone(),
                ..Default::default()
            },
            &args.map(str::to_owned),
        );
        assert!(app.deep && !app.glass);
        assert_eq!((app.mode, app.intensity), expected);
        app.dirty = true;
        let last_save = app.last_save;
        app.save_now();
        assert_eq!(app.lib.settings, settings);
        assert_eq!(app.last_save, last_save);
        assert!(app.dirty);
    }
}

fn sample_library() -> Library {
    Library {
        tracks: ["sample-a.wav", "sample-b.wav"]
            .into_iter()
            .map(|name| Track {
                path: name.into(),
                title: name.into(),
                duration: 60.,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

#[test]
fn one_recording_on_different_servers_is_distinct_without_leaking_ids() {
    let a = "https://one.example.test/rest/";
    let b = "https://two.example.test/rest/";
    let first = history_key(a, &song().id);
    assert!(year::is_remote(&first));
    assert_eq!(first, history_key(a, &song().id));
    assert_ne!(first, history_key(b, &song().id));
    assert_ne!(first, history_key(a, "other"));
    assert_ne!(history_key("a", "bc"), history_key("ab", "c"));
    let encoded = first.to_string_lossy();
    assert!(!encoded.contains("example") && !encoded.contains("private"));
}

#[test]
fn manual_next_survives_local_index_changes_and_disconnection_preserves_duplicates() {
    let (server, _listener) = listener();
    let mut app = isolated(sample_library());
    app.back.slot = Some(2);
    app.queue = vec![QueueId::Local(1), QueueId::Local(0), QueueId::Local(1)];
    app.current = Some(1);
    let id = server.identifier().to_owned();
    app.sources.connect_fixture(server);
    app.enqueue_remote(id.clone(), song());
    app.enqueue_remote(id, song());
    assert_eq!(app.server_queue.songs.len(), 1);
    assert_eq!(app.queue.len(), 4);
    assert_eq!(app.queue_slot(), Some(2));
    app.remove(0);
    assert_eq!(
        app.queue,
        [QueueId::Local(0), QueueId::Local(0), QueueId::Server(0)]
    );
    assert_eq!(app.queue_slot(), Some(1));
    let settings = app.preferences();
    assert_eq!(settings["queue"].as_array().unwrap().len(), 2);
    assert_eq!(settings["occurrence"], 1);
    assert!(!settings.to_string().contains("private-id-4382"));
    app.sources = Default::default();
    app.poll_server(&Context::default());
    assert_eq!(app.queue, [QueueId::Local(0), QueueId::Local(0)]);
    assert!(app.server_queue.songs.is_empty());
    assert_eq!(app.queue_slot(), Some(1));
    app.lib.settings = settings;
    let restored = isolated(app.lib);
    assert_eq!(restored.current, Some(0));
    assert_eq!(restored.queue, app.queue);
}

#[test]
fn long_pause_splits_history_without_recounting_a_play() {
    let mut app = isolated(sample_library());
    app.current = Some(0);
    app.record_progress(0.5);
    app.record_progress(0.5);
    assert_eq!(app.lib.history.len(), 1);
    assert_eq!(app.lib.history[0].seconds, 1.);
    app.lib.history[0].started -= 90;
    app.record_progress(1.);
    assert_eq!(app.lib.history.len(), 2);
    assert!(app.lib.history[1].continuation);
    app.history_index = None;
    app.record_progress(1.);
    assert!(!app.lib.history[2].continuation);
}

#[test]
#[ignore = "requires audio hardware, uses only a synthetic loopback song"]
fn muted_queue_to_player_lyrics_progress_and_disconnect() {
    let (server, socket) = listener();
    let id = server.identifier().to_owned();
    let responses = thread::spawn(move || {
        let bytes = crate::device_test::two_band_wav();
        let req = respond(&socket, "stream", "200 OK", bytes.len() as u64, &bytes);
        assert_eq!(req["id"], song().id);
        let lyric = serde_json::json!({"subsonic-response":{"status":"ok","lyricsList":{
            "structuredLyrics":[{"synced":true,"line":[
                {"start":0,"value":"第一处测试"},{"start":1600,"value":"第二处测试"}
            ]}]
        }}})
        .to_string();
        let req = respond(
            &socket,
            "getLyricsBySongId",
            "200 OK",
            lyric.len() as u64,
            lyric.as_bytes(),
        );
        assert_eq!(req["id"], song().id);
    });
    let mut app = isolated(sample_library());
    app.current = Some(0);
    app.queue = vec![QueueId::Local(0), QueueId::Local(1)];
    app.sources.connect_fixture(server);
    app.enqueue_remote(id.clone(), song());
    assert_eq!(
        app.queue,
        [QueueId::Local(0), QueueId::Server(0), QueueId::Local(1)]
    );
    app.step(false, false);
    assert!(app.sources.queue_pending());
    app.page = Page::Qq;
    app.sources.deactivate();
    let ctx = app.ctx.clone();
    let until = Instant::now() + Duration::from_secs(12);
    while app.position() < 0.1 || app.lines.len() != 2 || app.lib.history.is_empty() {
        assert!(
            Instant::now() < until,
            "queue failed to reach playing state"
        );
        let _ = ctx.run(Default::default(), |context| app.tick(context));
        thread::sleep(Duration::from_millis(10));
    }
    responses.join().unwrap();
    assert!(app.current.is_none());
    assert_eq!(app.queue_slot(), Some(1));
    assert_eq!(app.lines[1].text, "第二处测试");
    assert_eq!(app.lib.remote_titles.len(), 1);
    assert!(app.lib.history[0].seconds > 0.);
    assert!(year::is_remote(&app.lib.history[0].path));
    app.lib.settings = app.preferences();
    let saved = serde_json::to_string(&app.lib).unwrap();
    for hidden in [
        id.as_str(),
        "private-id-4382",
        "unit+test",
        "127.0.0.1",
        "第一处测试",
    ] {
        assert!(!saved.contains(hidden));
    }
    assert_eq!(app.lib.settings["queue"].as_array().unwrap().len(), 2);
    app.sources = Default::default();
    app.poll_server(&ctx);
    assert!(app.remote.is_none() && !app.loaded && app.lines.is_empty());
    assert_eq!(app.queue, [QueueId::Local(0), QueueId::Local(1)]);
}
