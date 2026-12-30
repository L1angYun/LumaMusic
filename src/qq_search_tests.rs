//! Offline search tests inject replies at the same channel boundary as the
//! workers. No test starts a search, pagination request or works lookup.
use super::*;

fn item(index: usize) -> Hit {
    Hit {
        mid: format!("M{index}"),
        album_mid: String::new(),
        numeric_id: Some(index as u64 + 1),
        title: format!("曲目{index}"),
        artist: "演奏者甲".into(),
        album: "录音室".into(),
    }
}

fn songs(start: usize, count: usize) -> Vec<Hit> {
    (start..start + count).map(item).collect()
}

fn first_page(count: usize) -> QqView {
    let (send, result) = mpsc::channel();
    let mut view = QqView {
        query: "合成搜索".into(),
        state: SearchState::Pending,
        active: Some(Request {
            query: "合成搜索".into(),
            result,
        }),
        ..Default::default()
    };
    send.send(Ok((
        [songs(0, count), vec![item(6000)], vec![item(7000)]],
        count >= 30,
    )))
    .unwrap();
    view.poll(&Context::default());
    assert!(matches!(view.state, SearchState::Ready));
    view
}

fn pending(view: &mut QqView) -> mpsc::Sender<qqmeta::Batch<Vec<Hit>>> {
    assert!(view.more.answer.is_none());
    let (send, receive) = mpsc::channel();
    view.more.answer = Some(receive);
    send
}

fn deliver(view: &mut QqView, reply: Result<Vec<Hit>, String>) {
    pending(view)
        .send(reply.map(|rows| {
            let more = rows.len() >= 30;
            (rows, more)
        }))
        .unwrap();
    view.more.poll(&mut view.hits[0]);
    assert!(view.more.answer.is_none());
}

#[test]
fn only_a_full_song_page_enables_more_and_page_fifty_is_inclusive() {
    // The two non-song tabs must not push 29 songs over the threshold.
    for count in [0, 1, 29] {
        let view = first_page(count);
        assert_eq!(view.more.page, 0);
        assert_eq!(view.category, usize::from(count == 0));
    }
    let mut view = first_page(30);
    for page in 2..=50 {
        assert_eq!(view.more.page, page);
        deliver(&mut view, Ok(songs((page as usize - 1) * 30, 30)));
    }
    assert_eq!(view.more.page, 0);
    assert_eq!(view.hits[0].len(), 1500);
    assert_eq!(view.hits[0].last().unwrap().mid, "M1499");
    assert_eq!(view.hits[1][0].mid, "M6000");
    assert_eq!(view.hits[2][0].mid, "M7000");
}

#[test]
fn receiving_more_reindexes_new_songs_without_losing_duplicate_queue_positions() {
    let ctx = Context::default();
    crate::design::setup(&ctx);
    let mut view = first_page(30);
    let target = item(29);
    let tracks = [Track {
        title: target.title,
        artist: target.artist,
        album: target.album,
        ..Default::default()
    }];
    view.index_songs(&tracks);
    assert_eq!(view.local.len(), 30);
    let send = pending(&mut view);
    view.more.poll(&mut view.hits[0]);
    assert!(view.more.answer.is_some());
    assert_eq!(view.more.page, 2);
    send.send(Ok((songs(29, 30), true))).unwrap();
    // The normal frame polls before rebuilding the local-match index.
    let (action, _) = tests::frame(&ctx, &mut view, vec![], &tracks, &[]);
    assert!(action.is_none());
    assert_eq!(view.more.page, 3);
    assert_eq!(view.local.len(), 60);
    for slot in [29, 30] {
        assert_eq!(view.local[slot].index(), Some(0));
    }
        let play = tests::click_label("播放", 0, |ui, r| view.results(ui, r, &[]));
    let Action::OnlineSong { songs, slot: 0 } = play else {
        panic!("expected QQ queue")
    };
    assert_eq!(songs.len(), 60);
    assert_eq!(songs[29], songs[30]);
    assert_eq!(songs[31].mid, "M30");
    assert_eq!(songs.last().unwrap().mid, "M58");
}

#[test]
fn a_replayed_whole_page_stops_without_appending_even_when_credits_change() {
    let mut view = first_page(30);
    deliver(&mut view, Ok(songs(30, 30)));
    let original = search_songs(&view.hits[0]);
    let mut replay = songs(0, 30);
    replay[6].artist = "不同的署名".into();
    deliver(&mut view, Ok(replay));
    assert_eq!(view.more.page, 0);
    assert_eq!(search_songs(&view.hits[0]), original);
    assert!(view.more.failed.is_none());
}

#[test]
fn overlapping_ranges_and_a_short_repeated_tail_are_real_occurrences() {
    let mut view = first_page(30);
    deliver(&mut view, Ok(songs(30, 30)));
    // The sequence exists across the old page boundary, never as a whole page.
    deliver(&mut view, Ok(songs(15, 30)));
    assert_eq!(view.more.page, 4);
    assert_eq!(view.hits[0].len(), 90);
    assert_eq!(view.hits[0][60].mid, "M15");
    deliver(&mut view, Ok(vec![item(44)]));
    assert_eq!(view.more.page, 0);
    assert_eq!(view.hits[0].len(), 91);
    assert_eq!(view.hits[0][89].mid, view.hits[0][90].mid);
}

#[test]
fn empty_and_short_pages_end_loading_without_removing_previous_rows() {
    for len in [0, 1, 29] {
        let mut view = first_page(30);
        deliver(&mut view, Ok(songs(30, len)));
        assert_eq!(view.more.page, 0);
        assert_eq!(
            search_songs(&view.hits[0]),
            search_songs(&songs(0, 30 + len))
        );
        assert!(view.more.failed.is_none());
    }
}

#[test]
fn retry_keeps_the_failed_page_and_accepts_exactly_one_replacement() {
    let mut view = first_page(30);
    deliver(&mut view, Ok(songs(30, 30)));
    drop(pending(&mut view));
    view.more.poll(&mut view.hits[0]);
    assert_eq!(view.more.page, 3);
    assert!(view.more.failed.is_some());
    deliver(&mut view, Err("暂时不可用".into()));
    assert_eq!(view.more.failed.as_deref(), Some("暂时不可用"));
    assert_eq!(view.hits[0].len(), 60);
    assert_eq!(view.more.page, 3);

    // Exercise the control alone so its click cannot launch a live request.
    let ctx = Context::default();
    crate::design::setup(&ctx);
    let row = rect(0., 0., 658., 64.);
    let control = |events| {
        let mut clicked = false;
        let _ = ctx.run(
            RawInput {
                screen_rect: Some(row),
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                    clicked |= view.more.control(ui, row);
                });
            },
        );
        clicked
    };
    assert!(!control(vec![]));
    assert!(control(tests::click(row.center())));
    deliver(&mut view, Ok(songs(60, 30)));
    view.more.poll(&mut view.hits[0]);
    assert_eq!(view.more.page, 4);
    assert!(view.more.failed.is_none());
    assert_eq!(search_songs(&view.hits[0]), search_songs(&songs(0, 90)));
}

#[test]
fn replacing_the_search_discards_queued_and_late_pagination_replies() {
    for already_sent in [false, true] {
        let mut view = first_page(30);
        let send = pending(&mut view);
        if already_sent {
            send.send(Ok((songs(30, 30), true))).unwrap();
        }
        let destination = Share::Album("ALB7".into());
        view.submit(&Context::default(), destination.url());
        if !already_sent {
            assert!(send.send(Ok((songs(30, 30), true))).is_err());
        }
        view.more.poll(&mut view.hits[0]);
        assert!(matches!(view.state, SearchState::Link(ref s) if s == &destination));
        assert!(view.hits.iter().all(Vec::is_empty));
        assert!(view.more.answer.is_none() && view.more.failed.is_none());
        assert_eq!(view.more.page, 0);
    }
}

#[test]
fn artist_and_album_navigation_preserve_the_originating_search_and_loaded_pages() {
    let mut view = first_page(30);
    deliver(&mut view, Ok(songs(30, 30)));
    for (category, expected) in [
        (1, Share::Singer("M6000".into())),
        (2, Share::Album("M7000".into())),
    ] {
        view.category = category;
        let title = view.hits[category][0].title.clone();
        let action = tests::click_label(&title, 0, |ui, r| view.results(ui, r, &[]));
        let Action::Browse(target, name) = action else {
            panic!("expected a native detail")
        };
        assert_eq!(target, expected);
        assert_eq!(name, title);
        view.open_works(target, name);
        assert!(view.detail.is_some());
        // Return via the search tab before the first detail frame can start I/O.
        view.select_section(0);
        assert!(view.detail.is_none());
        assert_eq!(view.category, category);
        assert_eq!(view.query, "合成搜索");
        assert_eq!(view.hits[0].len(), 60);
        assert_eq!(view.more.page, 3);
        assert!(matches!(view.state, SearchState::Ready));
    }
}

#[test]
fn album_and_artist_share_buttons_select_the_exact_native_target() {
    let ctx = Context::default();
    crate::design::setup(&ctx);
    let mut view = QqView::default();
    for (target, label) in [
        (Share::Album("ALB7".into()), "查看专辑"),
        (Share::Singer("SNG9".into()), "歌手作品"),
    ] {
        view.submit(&ctx, target.url());
        let (_, controls) = tests::frame(&ctx, &mut view, vec![], &[], &[]);
        let (action, _) = tests::frame(&ctx, &mut view, tests::click(controls[label]), &[], &[]);
        assert!(matches!(action, Some(Action::Browse(share, _)) if share == target));
        assert!(view.active.is_none() && view.detail.is_none());
    }
}

#[test]
fn shared_detail_back_button_returns_to_the_selected_result_category() {
    let ctx = Context::default();
    crate::design::setup(&ctx);
    let mut view = first_page(30);
    view.category = 2;
    // Use the already-loaded form of the same native detail for a real Back
    // click. Rendering a fresh album or artist detail would start a worker.
    let snapshot = search_list("示例曲目".into(), &view.hits[0]);
    view.open_daily(snapshot);
    let (_, controls) = tests::frame(&ctx, &mut view, vec![], &[], &[]);
    let (action, _) = tests::frame(&ctx, &mut view, tests::click(controls["返回"]), &[], &[]);
    assert!(action.is_none() && view.detail.is_none());
    let (_, controls) = tests::frame(&ctx, &mut view, vec![], &[], &[]);
    assert!(controls.contains_key("曲目7000"));
    assert_eq!(view.category, 2);
    assert_eq!(view.more.page, 2);
}
