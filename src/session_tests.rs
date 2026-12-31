use super::*;
use crate::library::{QqBinding, QqBindingStatus, QqList, QqSong};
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
    assert_eq!(app.scene_fps, 0);
    for rate in [0, 30, 60, 120, 73] {
        app.scene_fps = rate;
        app.pure = true;
        let settings = app.preferences();
        app = isolated(Library {
            settings,
            ..Default::default()
        });
        assert_eq!(app.scene_fps, if rate == 73 { 0 } else { rate });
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

// The same recording straddles both 100-row boundaries. The saved paths
// come from the real local matcher, while the source retains every row.
fn long_library(root: &Path, occurrence: usize) -> Library {
    let mut tracks = Vec::new();
    let mut songs = Vec::new();
    for row in 1..=201 {
        let recording = match row {
            101 | 200 | 201 => 100,
            _ => row,
        };
        let source = QqSong {
            mid: format!("Fixture{recording:03}"),
            title: format!("测试曲目{recording:03}"),
            artist: "合成样本".into(),
            album: "边界测试".into(),
            duration: 180.,
            album_mid: String::new(),
        };
        if row == recording {
            tracks.push(Track {
                path: root.join(format!("{recording:03}.wav")),
                title: source.title.clone(),
                artist: source.artist.clone(),
                album: source.album.clone(),
                duration: source.duration,
                ..Default::default()
            });
        }
        songs.push(source);
    }
    let paths: Vec<_> = qq::resolve(&songs, &tracks)
        .into_iter()
        .map(|id| &tracks[id.unwrap()].path)
        .collect();
    let settings = json!({
        "queue": paths, "current": paths[99], "occurrence": occurrence,
        "seconds": 37.25, "cycle": 3,
    });
    Library {
        tracks,
        qq_lists: vec![QqList::new("跨页重复".into(), songs)],
        settings,
        ..Default::default()
    }
}

fn restore_session(lib: Library) -> App {
    // Snapshot mode deliberately bypasses occurrence restoration. Use the
    // normal constructor branch, without a native window or playback.
    App::with_state(
        &Context::default(),
        visuals::Visuals::default(),
        lib,
        &[],
        None,
    )
}

fn saved_library(app: &App) -> Library {
    let mut lib = app.lib.clone();
    lib.settings = app.preferences();
    serde_json::from_slice(&serde_json::to_vec(&lib).unwrap()).unwrap()
}

#[test]
fn long_queue_resumes_each_boundary_copy_after_missing_tracks_and_reindexing() {
    let dir = crate::provider::tests::scratch();
    // One-based source row and the zero-based slot after losing rows 17 and 150.
    let boundaries = [(100, 98), (101, 99), (200, 197), (201, 198)];
    for (occurrence, (row, slot)) in boundaries.into_iter().enumerate() {
        let app = restore_session(long_library(dir.path(), occurrence));
        assert_eq!(app.queue.len(), 201);
        assert_eq!(app.lib.qq_lists[0].songs.len(), 201);
        assert_eq!(app.queue_slot(), Some(row - 1));
        assert_eq!(app.occurrence(), occurrence);
        let missing = [16, 149].map(|n| app.queue_track(app.queue[n]).unwrap().path);
        let mut saved = saved_library(&app);
        saved.tracks.retain(|t| !missing.contains(&t.path));
        saved.tracks.reverse();
        let mut restored = restore_session(saved);
        assert_eq!(restored.queue.len(), 199);
        assert_eq!(restored.queue_slot(), Some(slot));
        assert_eq!(restored.occurrence(), occurrence);
        assert_eq!(restored.track().path, app.track().path);
        assert_eq!(restored.position(), 37.25);
        assert_eq!(restored.lib.qq_lists[0].songs, app.lib.qq_lists[0].songs);
        let current = restored.active_id().unwrap();
        let next = order::step(
            &restored.queue,
            current,
            false,
            restored.cycle_mode,
            true,
            &mut restored.back,
        );
        assert_eq!(next, restored.queue.get(slot + 1).copied());
        assert_eq!(restored.back.slot, Some((slot + 1).min(198)));
    }
}

#[test]
fn missing_current_recording_drops_all_queue_copies_but_no_source_rows() {
    let dir = crate::provider::tests::scratch();
    let app = restore_session(long_library(dir.path(), 3));
    let mut saved = saved_library(&app);
    saved.tracks.remove(app.current.unwrap());
    let restored = restore_session(saved);
    assert_eq!(restored.queue.len(), 197);
    assert_eq!(restored.queue_slot(), Some(0));
    assert_eq!(restored.position(), 0.);
    assert_eq!(restored.track().path, dir.path().join("001.wav"));
    let list = &restored.lib.qq_lists[0];
    assert_eq!(list.songs, app.lib.qq_lists[0].songs);
    let local = qq::resolve(&list.songs, &restored.lib.tracks);
    let missing: Vec<_> = local
        .iter()
        .enumerate()
        .filter_map(|(row, id)| id.is_none().then_some(row + 1))
        .collect();
    assert_eq!(missing, [100, 101, 200, 201]);
}

#[test]
fn manual_corrections_follow_individual_occurrences_through_reorder_and_restart() {
    let dir = crate::provider::tests::scratch();
    let mut app = restore_session(long_library(dir.path(), 1));
    let chosen = app.lib.tracks[7].path.clone();
    fs::write(&chosen, b"local fixture").unwrap();
    let missing = dir.path().join("unavailable.wav");
    let server = crate::source_key::binding("https://one.example.test/rest/", &song()).unwrap();
    let original = &mut app.lib.qq_lists[0];
    assert!(original.set_binding(99, QqBinding::Disabled));
    assert!(original.set_binding(100, QqBinding::Manual(chosen.clone())));
    assert!(original.set_binding(199, QqBinding::Server(server.clone())));
    assert!(original.set_binding(200, QqBinding::Manual(missing.clone())));

    let mut incoming = QqList::new(original.name.clone(), original.songs.clone());
    incoming.songs.rotate_left(1);
    let preview = crate::qq_refresh::compare(original, &incoming);
    assert_eq!((preview.kept_choices, preview.lost_choices), (4, 0));
    *original = preview.updated;
    let restored = restore_session(saved_library(&app));
    let list = &restored.lib.qq_lists[0];
    assert_eq!(list.songs, incoming.songs);
    let statuses = list.binding_statuses(&restored.lib.tracks);
    assert_eq!(statuses[98], QqBindingStatus::Disabled);
    assert_eq!(statuses[99], QqBindingStatus::Manual(7));
    assert_eq!(list.binding(99), QqBinding::Manual(chosen));
    assert_eq!(statuses[198], QqBindingStatus::Server);
    assert_eq!(list.server_binding(198), Some(&server));
    assert_eq!(list.server_binding(199), None);
    assert_eq!(statuses[199], QqBindingStatus::Missing);
    assert_eq!(list.binding(199), QqBinding::Manual(missing));
    // Editing a saved list does not rewrite the queue already in progress.
    assert_eq!(restored.queue_slot(), Some(100));
    assert_eq!(restored.queue, app.queue);
}

#[test]
fn switching_servers_and_exiting_preserves_source_rows_without_live_queue_entries() {
    let dir = crate::provider::tests::scratch();
    let mut app = restore_session(long_library(dir.path(), 2));
    let queue = app.queue.clone();
    let rows = app.lib.qq_lists[0].songs.clone();
    let first = crate::provider::Server::new("https://one.example.test", "fixture-key").unwrap();
    let second = crate::provider::Server::new("https://two.example.test", "fixture-key").unwrap();
    let id = first.identifier().to_owned();
    let binding = crate::source_key::binding(&id, &song()).unwrap();
    assert!(app.lib.qq_lists[0].set_binding(100, QqBinding::Server(binding.clone())));
    app.sources.connect_fixture(first);
    app.enqueue_remote(id.clone(), song());
    assert_eq!(app.queue[200], QueueId::Server(0));
    app.sources.connect_fixture(second);
    app.poll_server(&app.ctx.clone());
    app.enqueue_remote(id, song());
    assert_eq!(app.queue, queue);
    assert_eq!(app.queue_slot(), Some(199));
    assert!(app.server_queue.songs.is_empty());

    let second_id = app.sources.server_id().unwrap().to_owned();
    app.enqueue_remote(second_id, song());
    assert_eq!(app.queue.len(), 202);
    let saved = saved_library(&app);
    drop(app);
    let text = serde_json::to_string(&saved).unwrap();
    for hidden in ["fixture-key", "example.test", "private-id-4382"] {
        assert!(!text.contains(hidden));
    }
    let restored = restore_session(saved);
    assert_eq!(restored.queue, queue);
    assert_eq!(restored.queue_slot(), Some(199));
    assert!(restored.sources.server_id().is_none());
    let list = &restored.lib.qq_lists[0];
    assert_eq!(list.songs, rows);
    assert_eq!(list.server_binding(100), Some(&binding));
    for row in [99, 199, 200] {
        assert_eq!(list.binding(row), QqBinding::Auto);
    }
}

// Source rows 0 and 3 are disabled. The other rows alternate local and
// server copies of the same title, followed by a different manual recording.
const MIXED_ROWS: [(usize, Option<usize>); 5] = [
    (1, Some(0)),
    (2, None),
    (4, Some(0)),
    (5, None),
    (6, Some(1)),
];

fn mixed_fixture(root: &Path) -> (App, [tempfile::NamedTempFile; 2]) {
    // Only file existence matters here. No decodable audio or server traffic.
    let files = [0, 1].map(|_| tempfile::NamedTempFile::new_in(root).unwrap());
    let server = crate::provider::Server::new("https://mixed.example.test", "fixture").unwrap();
    let remote = song();
    let binding = crate::source_key::binding(server.identifier(), &remote).unwrap();
    let source = QqSong {
        title: remote.title,
        artist: remote.artist,
        duration: remote.duration,
        mid: "Repeated".into(),
        ..Default::default()
    };
    let local = Track {
        path: files[0].path().into(),
        title: source.title.clone(),
        artist: source.artist.clone(),
        duration: source.duration,
        ..Default::default()
    };
    let other = Track {
        path: files[1].path().into(),
        title: "另一个手选录音".into(),
        ..local.clone()
    };
    let mut list = QqList::new("混合歌单".into(), vec![source; 7]);
    for row in [0, 3] {
        assert!(list.set_binding(row, QqBinding::Disabled));
    }
    for row in [2, 5] {
        assert!(list.set_binding(row, QqBinding::Server(binding.clone())));
    }
    assert!(list.set_binding(4, QqBinding::Manual(local.path.clone())));
    assert!(list.set_binding(6, QqBinding::Manual(other.path.clone())));
    let mut app = isolated(Library {
        tracks: vec![local, other],
        qq_lists: vec![list],
        ..Default::default()
    });
    app.sources.connect_fixture(server);
    (app, files)
}

#[test]
fn mixed_plan_uses_original_rows_for_both_kinds_of_duplicates() {
    use QueueId::{Local, Server};
    let dir = crate::provider::tests::scratch();
    let (mut app, _files) = mixed_fixture(dir.path());
    let confirmed = app.sources.register_version(song()).unwrap();
    let list = &app.lib.qq_lists[0];
    let tracks = &app.lib.tracks;
    let plan = |row, rows: &[(usize, Option<usize>)]| {
        plan_mixed(list, tracks, row, rows, |binding| {
            (binding == &confirmed).then_some(Server(7))
        })
    };
    let expected = [Local(0), Server(7), Local(0), Server(7), Local(1)];
    for (slot, row) in [1, 2, 4, 5, 6].into_iter().enumerate() {
        let (queue, start) = plan(Some(row), &MIXED_ROWS).unwrap();
        assert_eq!(queue, expected);
        assert_eq!(start, slot);
    }
    assert_eq!(plan(None, &MIXED_ROWS).unwrap().1, 0);
    assert!(plan(None, &[]).is_none());
    assert!(plan(Some(3), &MIXED_ROWS).is_none());
    assert!(plan(None, &[(2, None), (2, None)]).is_none());
    assert!(plan(None, &[(5, None), (1, Some(0))]).is_none());
    assert!(plan(None, &[(7, Some(0))]).is_none());
    assert!(plan(None, &[(1, Some(99))]).is_none());
    assert!(plan(None, &[(0, Some(0))]).is_none());
    assert!(plan_mixed(list, tracks, None, &MIXED_ROWS, |_| Some(Local(0))).is_none());
}

#[test]
fn mixed_start_and_disconnect_keep_the_selected_local_occurrence() {
    use QueueId::{Local, Server};
    let dir = crate::provider::tests::scratch();
    let (mut app, _files) = mixed_fixture(dir.path());
    let confirmed = app.sources.register_version(song()).unwrap();
    app.start_mixed(0, Some(4), MIXED_ROWS.to_vec());
    app.engine.stop();
    assert_eq!(
        app.queue,
        [Local(0), Server(0), Local(0), Server(0), Local(1)]
    );
    assert_eq!(app.queue_slot(), Some(2));
    assert_eq!(app.occurrence(), 1);
    assert_eq!(app.server_queue.songs.len(), 1);
    assert!(!app.sources.song_pending());
    app.sources = Default::default();
    app.poll_server(&app.ctx.clone());
    assert_eq!(app.queue, [Local(0), Local(0), Local(1)]);
    assert_eq!(app.queue_slot(), Some(1));
    assert_eq!(app.occurrence(), 1);
    assert!(app.server_queue.songs.is_empty());
    for row in [2, 5] {
        assert_eq!(app.lib.qq_lists[0].server_binding(row), Some(&confirmed));
    }
}

fn reject_mixed(app: &mut App, rows: &[(usize, Option<usize>)]) {
    let before = (app.queue.clone(), app.queue_slot(), app.active_id());
    app.start_mixed(0, Some(4), rows.to_vec());
    assert_eq!(
        (app.queue.clone(), app.queue_slot(), app.active_id()),
        before
    );
    assert!(app.server_queue.songs.is_empty());
    assert!(app.server_queue.pending.is_none());
    assert!(!app.loaded && !app.sources.song_pending());
}

#[test]
fn mixed_start_rejects_unverified_and_stale_server_choices_without_local_fallback() {
    let dir = crate::provider::tests::scratch();
    let (mut app, _files) = mixed_fixture(dir.path());
    // A local namesake is an exact match for every row, even the server rows.
    let list = &app.lib.qq_lists[0];
    assert_eq!(qq::resolve(&list.songs, &app.lib.tracks), [Some(0); 7]);
    reject_mixed(&mut app, &MIXED_ROWS);
    let mut fallback = MIXED_ROWS;
    fallback[1].1 = Some(0);
    fallback[3].1 = Some(0);
    reject_mixed(&mut app, &fallback);

    // A fresh login at the same address has not verified the previous
    // account's version, even when its local binding still has the same key.
    let prior = app.sources.register_version(song()).unwrap();
    let fresh = crate::provider::Server::new("https://mixed.example.test", "other").unwrap();
    app.sources.connect_fixture(fresh);
    assert!(app.sources.version(&prior.key).is_none());
    reject_mixed(&mut app, &MIXED_ROWS);

    // Only the first copy has been confirmed for a reused ID. The stale
    // second copy must abort the whole request without caching a partial plan.
    let replacement = Song {
        duration: 8.,
        ..song()
    };
    let updated = app.sources.register_version(replacement).unwrap();
    let list = &mut app.lib.qq_lists[0];
    assert_eq!(list.server_binding(5).unwrap().key, updated.key);
    assert!(list.set_binding(2, QqBinding::Server(updated)));
    reject_mixed(&mut app, &MIXED_ROWS);
}

#[test]
fn mixed_start_rechecks_changed_reset_and_missing_local_bindings() {
    let dir = crate::provider::tests::scratch();
    let (mut app, [first, second]) = mixed_fixture(dir.path());
    app.sources.register_version(song()).unwrap();
    let alternate = QqBinding::Manual(second.path().into());
    assert!(app.lib.qq_lists[0].set_binding(4, alternate.clone()));
    reject_mixed(&mut app, &MIXED_ROWS);
    assert!(app.lib.qq_lists[0].set_binding(4, QqBinding::Manual(first.path().into())));
    // Resetting row 6 resolves to track 0, invalidating the cached track 1.
    assert!(app.lib.qq_lists[0].set_binding(6, QqBinding::Auto));
    reject_mixed(&mut app, &MIXED_ROWS);
    assert!(app.lib.qq_lists[0].set_binding(6, alternate));
    second.close().unwrap();
    reject_mixed(&mut app, &MIXED_ROWS);
}

#[test]
fn mixed_start_uses_reconfirmed_metadata_when_the_server_reuses_an_id() {
    let dir = crate::provider::tests::scratch();
    let (mut app, _files) = mixed_fixture(dir.path());
    let server = app.sources.server_id().unwrap().to_owned();
    app.enqueue_remote(server, song());
    let before = app.queue.clone();
    let original = app.queue[1];
    assert!(matches!(original, QueueId::Server(_)));
    let replacement = Song {
        title: "重新确认的现场录音".into(),
        duration: 46.,
        ..song()
    };
    let confirmed = app.sources.register_version(replacement.clone()).unwrap();
    let choice = QqBinding::Server(confirmed);
    assert!(app.lib.qq_lists[0].set_binding(2, choice.clone()));
    // Replacing one duplicate leaves the other stale. A rejected plan must
    // not have edited the already queued recording's metadata in place.
    app.start_mixed(0, Some(4), MIXED_ROWS.to_vec());
    assert_eq!(app.queue, before);
    assert_eq!(app.queue_track(original).unwrap().title, song().title);
    assert!(!app.loaded && !app.sources.song_pending());

    assert!(app.lib.qq_lists[0].set_binding(5, choice));
    app.start_mixed(0, Some(4), MIXED_ROWS.to_vec());
    app.engine.stop();
    assert_eq!(app.queue_slot(), Some(2));
    assert!(matches!(app.queue[1], QueueId::Server(_)));
    assert_eq!(app.queue[1], app.queue[3]);
    let track = app.queue_track(app.queue[1]).unwrap();
    assert_eq!(track.title, replacement.title);
    assert_eq!(track.duration, replacement.duration);
}

#[test]
fn an_active_stream_is_reusable_only_for_the_same_server_and_recording() {
    let mut queue = ServerQueue {
        connection: "https://one.example.test/rest/".into(),
        songs: vec![song()],
        active: Some(QueueId::Server(0)),
        ..Default::default()
    };
    let playing = queue.track(0).unwrap();
    assert!(queue.matches_stream(0, &playing));
    assert!(!queue.matches_stream(1, &playing));
    // The queue index can stay fixed while either the source or a single
    // field of the newly confirmed recording changes.
    for changed in [
        Song {
            id: "another-recording".into(),
            ..song()
        },
        Song {
            title: "回环样本（现场）".into(),
            ..song()
        },
        Song {
            artist: "另一位歌手".into(),
            ..song()
        },
        Song {
            album: "另一张专辑".into(),
            ..song()
        },
        Song {
            duration: 17.,
            ..song()
        },
    ] {
        queue.songs[0] = changed;
        assert!(!queue.matches_stream(0, &playing));
        assert!(queue.matches_stream(0, &queue.track(0).unwrap()));
    }
    queue.songs[0] = song();
    queue.connection = "https://two.example.test/rest/".into();
    assert!(!queue.matches_stream(0, &playing));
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
