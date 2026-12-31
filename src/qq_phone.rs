//! Logged-in QQ Music mobile recommendations rendered inside Luma.
//!
//! The provider returns a small, display-only description of the Android
//! recommendation page.  This module owns loading, artwork and all clicks;
//! only public metadata and playable QQ song identifiers cross the process.
use super::{Action, home, song_menu};
use crate::{
    design::*,
    library::QqSong,
    qq_catalog_port::{
        CardKind, PhoneCard, PhoneEntry, PhoneGroup, PhoneHome, PhoneModule, PhonePodcast,
    },
    qq_feed::Covers,
};
use egui::*;
use std::{
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::Duration,
};

const COVER_LIMIT: usize = 40;

pub(super) struct Phone {
    data: Option<PhoneHome>,
    pending: Option<Receiver<Option<PhoneHome>>>,
    attempted: bool,
    error: Option<String>,
    covers: Covers,
}

impl Default for Phone {
    fn default() -> Self {
        Self {
            data: None,
            pending: None,
            attempted: false,
            error: None,
            covers: Covers::default(),
        }
    }
}

impl Phone {
    fn begin(&mut self, ctx: &Context) {
        if self.pending.is_some() {
            return;
        }
        self.attempted = true;
        self.error = None;
        let (tx, rx) = mpsc::channel();
        let wake = ctx.clone();
        let spawned = thread::Builder::new()
            .name("QQ phone recommendations".into())
            .spawn(move || {
                let result = crate::qq_native::phone_home();
                let _ = tx.send(result);
                wake.request_repaint();
            });
        match spawned {
            Ok(_) => self.pending = Some(rx),
            Err(_) => self.error = Some("无法启动手机推荐加载".into()),
        }
    }

    fn poll(&mut self, ctx: &Context) {
        let received = self.pending.as_ref().map(|rx| rx.try_recv());
        match received {
            None => {}
            Some(Err(TryRecvError::Empty)) => {}
            Some(Err(TryRecvError::Disconnected)) => {
                self.pending = None;
                self.error = Some("手机推荐加载中断，请重试".into());
            }
            Some(Ok(None)) => {
                self.pending = None;
                self.error = Some("暂时无法读取你的 QQ 音乐推荐".into());
            }
            Some(Ok(Some(home))) => {
                self.pending = None;
                let urls = cover_urls(&home);
                let count = self.covers.replace_urls(&urls, COVER_LIMIT);
                self.covers.dispatch(ctx, count);
                self.data = Some(home);
                self.error = None;
            }
        }
        self.covers.upload(ctx);
        if self.pending.is_some() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    #[cfg(test)]
    pub(super) fn loaded(home: PhoneHome) -> Self {
        Self {
            data: Some(home),
            ..Default::default()
        }
    }
}

pub(super) fn show(
    ui: &mut Ui,
    r: Rect,
    phone: &mut Phone,
    now: Option<song_menu::Current>,
) -> Option<Action> {
    phone.poll(ui.ctx());
    if phone.data.is_none() && phone.pending.is_none() && !phone.attempted {
        phone.begin(ui.ctx());
    }
    let loading = phone.pending.is_some();
    let error = phone.error.clone();
    if phone.data.is_none() {
        empty(ui, r, loading, error.as_deref(), phone);
        return None;
    }
    let mut action = None;
    let mut refresh = false;
    {
        let data = phone.data.as_ref().expect("checked above");
        let covers = &phone.covers;
        ui.scope_builder(
            UiBuilder::new()
                .id_salt("qq-phone-page")
                .max_rect(r)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(r));
                ui.spacing_mut().item_spacing.y = 0.;
                let header = rect(r.left(), r.top(), r.width(), 48.);
                let line = header.top() + 20.;
                let heading =
                    LabelLayout::single_line(ui, "为你推荐", 20., 2, FG, header.width() - 112.);
                let used = heading.width();
                heading.paint(ui, pos2(header.left(), line), Align2::LEFT_CENTER, FG);
                label(
                    ui,
                    header.left() + used + 10.,
                    line + 1.,
                    if loading {
                        "正在刷新来自 QQ 音乐手机端的推荐…"
                    } else if phone.error.is_some() {
                        "上次刷新失败，正在显示上次内容"
                    } else {
                        "来自 QQ 音乐手机端的专属推荐"
                    },
                    13.,
                    0,
                    DIM,
                    (header.width() - used - 10. - 112.).max(0.),
                );
                if loading {
                    Spinner::new()
                        .size(14.)
                        .color(ACC)
                        .paint_at(ui, center(header.right() - 76., line, 15., 15.));
                    label(ui, header.right() - 57., line, "刷新中", 13., 1, DIM, 57.);
                } else if pill(
                    ui,
                    rect(header.right() - 96., header.top() + 3., 96., 34.),
                    Some(S::Refresh),
                    "刷新",
                    false,
                ) {
                    refresh = true;
                }
                let top = header.bottom() + 8.;
                // The heading is painted at fixed positions; reserve its height
                // in the layout so the scroll area starts below it.
                ui.allocate_space(vec2(r.width(), top - r.top()));
                ScrollArea::vertical()
                    .id_salt("qq-phone-feed")
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        let width = ui.available_width() - 10.;
                        render_modules(ui, width, data, covers, now, &mut action);
                        ui.add_space(crate::design::DOCK_CLEARANCE);
                    });
            },
        );
    }
    if refresh && !loading {
        phone.begin(ui.ctx());
    }
    action
}

fn empty(ui: &mut Ui, r: Rect, loading: bool, error: Option<&str>, phone: &mut Phone) {
    ui.scope_builder(
        UiBuilder::new()
            .id_salt("qq-phone-page")
            .max_rect(r)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(r));
            let c = r.center();
            if loading {
                Spinner::new()
                    .size(22.)
                    .color(ACC)
                    .paint_at(ui, center(c.x, c.y - 20., 24., 24.));
                txt(
                    ui,
                    c + vec2(0., 17.),
                    Align2::CENTER_CENTER,
                    "正在加载你的 QQ 音乐推荐…",
                    15.,
                    1,
                    DIM,
                    r.width() - 24.,
                );
            } else {
                draw(ui, c.x, c.y - 46., 32., S::MusicNote, QUIET);
                txt(
                    ui,
                    c - vec2(0., 3.),
                    Align2::CENTER_CENTER,
                    error.unwrap_or("暂时没有可用的 QQ 音乐推荐"),
                    15.,
                    1,
                    DIM,
                    r.width() - 24.,
                );
                if pill(
                    ui,
                    center(c.x, c.y + 43., 116., 36.),
                    None,
                    "重新加载",
                    false,
                ) {
                    phone.begin(ui.ctx());
                }
            }
        },
    );
}

fn render_modules(
    ui: &mut Ui,
    width: f32,
    data: &PhoneHome,
    covers: &Covers,
    now: Option<song_menu::Current>,
    action: &mut Option<Action>,
) {
    let compact = width < 520.;
    for (mi, module) in data.modules.iter().enumerate() {
        ui.push_id(("qq-phone-module", mi), |ui| match module {
            PhoneModule::Songs {
                key,
                title,
                subtitle,
                songs,
            } => {
                let slot = super::first_playable_slot(songs);
                if section_header(ui, width, title, subtitle, slot.is_some(), compact)
                    && let Some(slot) = slot
                {
                    *action = Some(Action::OnlineSong {
                        songs: songs.clone(),
                        slot,
                    });
                }
                let shown = match key.as_str() {
                    "daily" => 6,
                    "new" => 6,
                    _ => 5,
                };
                let row_h = if compact { 43. } else { 48. };
                for i in 0..songs.len().min(shown) {
                    let row = band(ui, width, row_h);
                    if let Some(chosen) = home::new_song(ui, row, i, songs, now) {
                        *action = Some(chosen);
                    }
                }
            }
            PhoneModule::Entries {
                title,
                subtitle,
                entries,
            } => {
                section_header(ui, width, title, subtitle, false, compact);
                entries_grid(ui, width, entries, data, compact, action);
            }
            PhoneModule::Exclusive {
                title,
                subtitle,
                cards,
            } => {
                section_header(ui, width, title, subtitle, false, compact);
                exclusive_grid(ui, width, cards, covers, compact, action);
            }
            PhoneModule::Groups {
                title,
                subtitle,
                groups,
            } => {
                section_header(ui, width, title, subtitle, false, compact);
                for (i, group) in groups.iter().enumerate() {
                    group_block(ui, width, i, group, covers, now, compact, action);
                    ui.add_space(10.);
                }
            }
            PhoneModule::Playlists {
                title,
                subtitle,
                playlists,
            } => {
                section_header(ui, width, title, subtitle, false, compact);
                playlists_grid(ui, width, playlists, covers, compact, action);
            }
            PhoneModule::Podcasts {
                title,
                subtitle,
                podcasts,
            } => {
                section_header(ui, width, title, subtitle, false, compact);
                podcasts_grid(ui, width, podcasts, covers, compact);
            }
        });
        ui.add_space(18.);
    }
}

fn band(ui: &mut Ui, width: f32, height: f32) -> Rect {
    ui.allocate_space(vec2(width, height)).1
}

/// A module heading with a subtitle on the second line and an optional play
/// button on the right.  Returns true when the play button was pressed.
fn section_header(
    ui: &mut Ui,
    width: f32,
    title: &str,
    subtitle: &str,
    play: bool,
    compact: bool,
) -> bool {
    let h = if compact { 40. } else { 44. };
    let r = band(ui, width, h);
    let y = r.top() + 20.;
    let max = r.width() - if play { 112. } else { 0. };
    let heading = LabelLayout::single_line(ui, title, 20., 2, FG, max);
    let used = heading.width();
    heading.paint(ui, pos2(r.left() + 2., y), Align2::LEFT_CENTER, FG);
    if !subtitle.is_empty() {
        label(
            ui,
            r.left() + used + 12.,
            y + 1.,
            subtitle,
            13.,
            0,
            DIM,
            (max - used - 12.).max(0.),
        );
    }
    play && pill(
        ui,
        rect(r.right() - 106., r.top() + 3., 106., 34.),
        Some(S::PlayFill),
        "播放全部",
        false,
    )
}

fn entries_grid(
    ui: &mut Ui,
    width: f32,
    entries: &[PhoneEntry],
    data: &PhoneHome,
    compact: bool,
    action: &mut Option<Action>,
) {
    // The phone feed also carries games and interactive features (type 900).
    // They are not listening entries and must never appear on this page.
    let entries: Vec<&PhoneEntry> = entries
        .iter()
        .filter(|item| matches!(item.kind, 500 | 700))
        .collect();
    let columns = if compact {
        2
    } else if width < 620. {
        3
    } else {
        4
    };
    let gap = 8.;
    let w = (width - gap * (columns - 1) as f32) / columns as f32;
    let h = 46.;
    let mut row_start = 0;
    while row_start < entries.len() {
        let row = band(ui, width, h);
        for col in 0..columns {
            let i = row_start + col;
            if i >= entries.len() {
                break;
            }
            let item = entries[i];
            let cell = rect(row.left() + col as f32 * (w + gap), row.top(), w, h);
            let resp = hit(ui, cell, ("qq-phone-entry", item.id, i));
            let hovered = resp.hovered() || resp.has_focus();
            ui.painter()
                .rect_filled(cell, 12., if hovered { pale(18) } else { PANEL });
            if hovered {
                ui.painter().rect_stroke(
                    cell,
                    12.,
                    Stroke::new(1_f32, pale(22)),
                    StrokeKind::Inside,
                );
            }
            label(
                ui,
                cell.left() + 10.,
                cell.top() + 17.,
                &item.title,
                13.5,
                1,
                if hovered { ACC } else { FG },
                cell.width() - 20.,
            );
            let fallback = match item.kind {
                700 => "沉浸刷歌",
                500 if item.subtype == 510 => "每日 30 首",
                500 => "官方歌单",
                _ => "",
            };
            let sub = if item.subtitle.is_empty() {
                fallback
            } else {
                item.subtitle.as_str()
            };
            if !sub.is_empty() {
                label(
                    ui,
                    cell.left() + 10.,
                    cell.top() + 33.,
                    sub,
                    11.,
                    0,
                    DIM,
                    cell.width() - 20.,
                );
            }
            let tip = match item.kind {
                700 => "播放猜你喜欢 · 沉浸刷歌",
                500 if item.subtype == 510 => "播放每日 30 首",
                500 => "打开官方歌单",
                _ => "打开入口",
            };
            let resp = resp.on_hover_text(tip);
            if resp.clicked() {
                if let Some(chosen) = entry_action(item, data) {
                    *action = Some(chosen);
                }
            }
        }
        row_start += columns;
        ui.add_space(6.);
    }
}

fn entry_action(item: &PhoneEntry, data: &PhoneHome) -> Option<Action> {
    let _ = item.dirid;
    match (item.kind, item.subtype) {
        (700, _) => songs_for(data, "flow")
            .or_else(|| songs_for(data, "daily"))
            .and_then(|songs| {
                super::first_playable_slot(songs).map(|slot| Action::OnlineSong {
                    songs: songs.to_vec(),
                    slot,
                })
            }),
        (500, 510) => songs_for(data, "daily").and_then(|songs| {
            super::first_playable_slot(songs).map(|slot| Action::OnlineSong {
                songs: songs.to_vec(),
                slot,
            })
        }),
        (500, _) => i64::try_from(item.id)
            .ok()
            .filter(|id| *id > 0)
            .map(Action::OnlineList),
        _ => None,
    }
}

fn songs_for<'a>(data: &'a PhoneHome, key: &str) -> Option<&'a [QqSong]> {
    data.modules.iter().find_map(|module| match module {
        PhoneModule::Songs {
            key: found, songs, ..
        } if found == key => Some(songs.as_slice()),
        _ => None,
    })
}

fn exclusive_grid(
    ui: &mut Ui,
    width: f32,
    cards: &[PhoneCard],
    covers: &Covers,
    compact: bool,
    action: &mut Option<Action>,
) {
    if cards.is_empty() {
        return;
    }
    let gap = 12.;
    let target = if compact { 130. } else { 150. };
    let max_columns = if compact { 3 } else { 4 };
    let columns = (((width + gap) / (target + gap)).ceil() as usize).clamp(2, max_columns);
    let card_w = (width - gap * (columns - 1) as f32) / columns as f32;
    let mut index = 0;
    for chunk in cards.chunks(columns) {
        let has_mix = chunk.iter().any(|card| card.kind == CardKind::Mix);
        let extra = if has_mix { 98. } else { 62. };
        let row = band(ui, width, card_w + extra);
        if ui.is_rect_visible(row) {
            for (col, card) in chunk.iter().enumerate() {
                let cell = rect(
                    row.left() + col as f32 * (card_w + gap),
                    row.top(),
                    card_w,
                    row.height(),
                );
                exclusive_card(ui, cell, card, covers, index + col, action);
            }
        }
        index += chunk.len();
        ui.add_space(12.);
    }
}

fn exclusive_card(
    ui: &mut Ui,
    cell: Rect,
    card: &PhoneCard,
    covers: &Covers,
    index: usize,
    action: &mut Option<Action>,
) {
    let resp = hit(ui, cell, ("qq-phone-card", index, &card.title));
    let hovered = resp.hovered() || resp.has_focus();
    if hovered {
        ui.painter().rect_filled(cell, 14., pale(12));
    }
    let art = rect(
        cell.left() + 6.,
        cell.top() + 6.,
        (cell.width() - 12.).max(0.),
        (cell.width() - 12.).max(0.),
    );
    let texture = card.cover.as_deref().and_then(|url| covers.texture(url));
    home::cover_art(ui, art, texture);
    if hovered {
        ui.painter()
            .rect_filled(art, 11., Color32::from_black_alpha(64));
        ui.painter().circle_filled(art.center(), 18., WHITE);
        draw(
            ui,
            art.center().x + 1.,
            art.center().y,
            20.,
            S::PlayFill,
            BASE,
        );
    }
    let title_y = art.bottom() + 11.;
    label(
        ui,
        cell.left() + 7.,
        title_y,
        &card.title,
        14.5,
        1,
        if hovered { ACC } else { FG },
        cell.width() - 14.,
    );
    match card.kind {
        CardKind::Mix => {
            let base = title_y + 17.;
            for (i, song) in card.songs.iter().take(3).enumerate() {
                label(
                    ui,
                    cell.left() + 7.,
                    base + i as f32 * 17.,
                    &format!("· {}", song.title),
                    12.,
                    0,
                    DIM,
                    cell.width() - 14.,
                );
            }
        }
        CardKind::Song => {
            let sub = if card.subtitle.is_empty() {
                "单曲"
            } else {
                card.subtitle.as_str()
            };
            label(
                ui,
                cell.left() + 7.,
                title_y + 17.,
                sub,
                12.,
                0,
                DIM,
                cell.width() - 14.,
            );
        }
        CardKind::Playlist => {
            label(
                ui,
                cell.left() + 7.,
                title_y + 17.,
                "歌单 · 点击查看",
                12.,
                0,
                DIM,
                cell.width() - 14.,
            );
        }
    }
    let tip = match card.kind {
        CardKind::Playlist => "打开歌单",
        CardKind::Mix => "播放这个合集",
        CardKind::Song => "播放这首歌",
    };
    let resp = resp.on_hover_text(tip);
    if !resp.clicked() {
        return;
    }
    match card.kind {
        CardKind::Playlist => {
            if let Some(playlist) = &card.playlist {
                *action = Some(Action::OnlineList(playlist.id));
            }
        }
        CardKind::Song | CardKind::Mix => {
            if let Some(slot) = super::first_playable_slot(&card.songs) {
                *action = Some(Action::OnlineSong {
                    songs: card.songs.clone(),
                    slot,
                });
            }
        }
    }
}

fn group_block(
    ui: &mut Ui,
    width: f32,
    index: usize,
    group: &PhoneGroup,
    covers: &Covers,
    now: Option<song_menu::Current>,
    compact: bool,
    action: &mut Option<Action>,
) {
    ui.push_id(("qq-group", index), |ui| {
        let head = band(ui, width, 44.);
        let art = rect(head.left(), head.top() + 2., 38., 38.);
        home::cover_art(
            ui,
            art,
            group.cover.as_deref().and_then(|url| covers.texture(url)),
        );
        label(
            ui,
            head.left() + 48.,
            head.center().y,
            &group.title,
            15.5,
            1,
            FG,
            (head.width() - 48. - 108.).max(0.),
        );
        if let Some(slot) = super::first_playable_slot(&group.songs)
            && pill(
                ui,
                rect(head.right() - 96., head.center().y - 14., 96., 28.),
                Some(S::PlayFill),
                "播放全部",
                false,
            )
        {
            *action = Some(Action::OnlineSong {
                songs: group.songs.clone(),
                slot,
            });
        }
        let row_h = if compact { 43. } else { 47. };
        let shown = group.songs.len().min(4);
        for i in 0..shown {
            let row = band(ui, width, row_h);
            if let Some(chosen) = home::new_song(ui, row, i, &group.songs, now) {
                *action = Some(chosen);
            }
        }
    });
}

fn playlists_grid(
    ui: &mut Ui,
    width: f32,
    playlists: &[crate::qq_discovery::Collection],
    covers: &Covers,
    compact: bool,
    action: &mut Option<Action>,
) {
    if playlists.is_empty() {
        return;
    }
    let gap = 12.;
    let target = if compact { 150. } else { 175. };
    let columns = (((width + gap) / (target + gap)).ceil() as usize).clamp(2, 4);
    let side = (width - gap * (columns - 1) as f32) / columns as f32;
    let strip_h = side + 51.;
    let mut index = 0;
    for chunk in playlists.chunks(columns) {
        let strip = band(ui, width, strip_h);
        if ui.is_rect_visible(strip) {
            for (col, item) in chunk.iter().enumerate() {
                let cell = rect(
                    strip.left() + col as f32 * (side + gap),
                    strip.top(),
                    side,
                    strip_h,
                );
                let texture = item.cover.as_deref().and_then(|url| covers.texture(url));
                if home::playlist(ui, cell, item, index + col, texture) {
                    *action = Some(Action::OnlineList(item.id));
                }
            }
        }
        index += chunk.len();
        ui.add_space(12.);
    }
}

fn podcasts_grid(
    ui: &mut Ui,
    width: f32,
    podcasts: &[PhonePodcast],
    covers: &Covers,
    compact: bool,
) {
    if podcasts.is_empty() {
        return;
    }
    let gap = 12.;
    let target = if compact { 130. } else { 160. };
    let columns = (((width + gap) / (target + gap)).ceil() as usize).clamp(2, 4);
    let card_w = (width - gap * (columns - 1) as f32) / columns as f32;
    let height = card_w + 72.;
    for chunk in podcasts.chunks(columns) {
        let row = band(ui, width, height);
        if ui.is_rect_visible(row) {
            for (col, item) in chunk.iter().enumerate() {
                let cell = rect(
                    row.left() + col as f32 * (card_w + gap),
                    row.top(),
                    card_w,
                    height,
                );
                let resp = hit(ui, cell, ("qq-phone-podcast", item.id, &item.title));
                let hovered = resp.hovered() || resp.has_focus();
                let art = rect(cell.left(), cell.top(), card_w, card_w);
                home::cover_art(
                    ui,
                    art,
                    item.cover.as_deref().and_then(|url| covers.texture(url)),
                );
                let title_area = rect(cell.left(), art.bottom() + 6., card_w, 34.);
                two_line_title(ui, title_area, &item.title, if hovered { ACC } else { FG });
                label(
                    ui,
                    cell.left(),
                    art.bottom() + 53.,
                    &item.subtitle,
                    11.5,
                    1,
                    DIM,
                    card_w,
                );
                let _ = resp.on_hover_text("手机端节目入口，Luma 暂未接入播客播放");
            }
        }
        ui.add_space(12.);
    }
}

fn add_cover(urls: &mut Vec<String>, cover: &Option<String>) {
    if let Some(url) = cover {
        if !url.is_empty() && !urls.contains(url) {
            urls.push(url.clone());
        }
    }
}

fn cover_urls(home: &PhoneHome) -> Vec<String> {
    let mut urls = Vec::new();
    for module in &home.modules {
        match module {
            PhoneModule::Exclusive { cards, .. } => {
                for card in cards {
                    add_cover(&mut urls, &card.cover);
                }
            }
            PhoneModule::Groups { groups, .. } => {
                for group in groups {
                    add_cover(&mut urls, &group.cover);
                }
            }
            PhoneModule::Playlists { playlists, .. } => {
                for playlist in playlists {
                    add_cover(&mut urls, &playlist.cover);
                }
            }
            PhoneModule::Podcasts { podcasts, .. } => {
                for podcast in podcasts {
                    add_cover(&mut urls, &podcast.cover);
                }
            }
            _ => {}
        }
    }
    urls
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(mid: &str, title: &str, album: &str) -> QqSong {
        QqSong {
            mid: mid.into(),
            title: title.into(),
            artist: "歌手".into(),
            album: album.into(),
            ..Default::default()
        }
    }

    fn phone(home: PhoneHome) -> Phone {
        Phone {
            data: Some(home),
            ..Default::default()
        }
    }

    fn render(
        ctx: &Context,
        phone: &mut Phone,
        now: Option<song_menu::Current>,
        events: Vec<Event>,
    ) -> (Option<Action>, Vec<(String, Pos2)>) {
        let area = rect(0., 0., 658., 2400.);
        let mut action = None;
        let out = ctx.run(
            RawInput {
                screen_rect: Some(area),
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                    if let Some(value) = show(ui, area, phone, now) {
                        action = Some(value);
                    }
                });
            },
        );
        let mut texts = Vec::new();
        for shape in out.shapes {
            if let Shape::Text(text) = shape.shape {
                let bounds = text.visual_bounding_rect();
                if shape.clip_rect.contains(bounds.center()) {
                    texts.push((text.galley.text().to_owned(), bounds.center()));
                }
            }
        }
        (action, texts)
    }

    fn positions(texts: &[(String, Pos2)], label: &str) -> Vec<Pos2> {
        texts
            .iter()
            .filter_map(|(text, pos)| (text == label).then_some(*pos))
            .collect()
    }

    fn position(texts: &[(String, Pos2)], label: &str, occurrence: usize) -> Pos2 {
        positions(texts, label)
            .get(occurrence)
            .copied()
            .unwrap_or_else(|| panic!("missing {label} #{occurrence} in {texts:?}"))
    }

    fn clicks(pos: Pos2, button: PointerButton) -> Vec<Event> {
        let press = |pressed| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        };
        vec![Event::PointerMoved(pos), press(true), press(false)]
    }

    fn click(pos: Pos2) -> Vec<Event> {
        clicks(pos, PointerButton::Primary)
    }

    fn play_all_home() -> PhoneHome {
        PhoneHome {
            modules: vec![
                PhoneModule::Songs {
                    key: "daily".into(),
                    title: "模块甲".into(),
                    subtitle: "副标题".into(),
                    songs: vec![song("bad mid", "坏", "甲专辑"), song("M01", "甲", "甲专辑")],
                },
                PhoneModule::Songs {
                    key: "new".into(),
                    title: "模块乙".into(),
                    subtitle: "副标题".into(),
                    songs: vec![song("M02", "乙", "乙专辑"), song("M03", "丙", "丙专辑")],
                },
                PhoneModule::Songs {
                    key: "empty".into(),
                    title: "空模块".into(),
                    subtitle: "副标题".into(),
                    songs: Vec::new(),
                },
                PhoneModule::Groups {
                    title: "分组".into(),
                    subtitle: "副标题".into(),
                    groups: vec![PhoneGroup {
                        title: "分组一".into(),
                        cover: None,
                        songs: vec![song("", "空", ""), song("M04", "丁", "丁专辑")],
                    }],
                },
            ],
        }
    }

    #[test]
    fn each_phone_module_and_group_play_all_targets_its_own_songs_and_slot() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut phone = phone(play_all_home());
        let (_, texts) = render(&ctx, &mut phone, None, vec![]);
        let mut buttons = positions(&texts, "播放全部");
        buttons.sort_by(|a, b| a.y.total_cmp(&b.y));
        assert_eq!(buttons.len(), 3, "empty module must not offer play all");
        let expected = [(1, "M01", 2), (0, "M02", 2), (1, "M04", 2)];
        for (index, (pos, (slot, mid, len))) in buttons.into_iter().zip(expected).enumerate() {
            let (action, _) = render(&ctx, &mut phone, None, click(pos));
            let Some(Action::OnlineSong {
                songs,
                slot: chosen,
            }) = action
            else {
                panic!("模块 {index} 播放全部没有返回歌曲");
            };
            assert_eq!(chosen, slot, "模块 {index}");
            assert_eq!(songs.len(), len, "模块 {index}");
            assert_eq!(songs[chosen].mid, mid, "模块 {index}");
        }
    }

    fn shared_song_home() -> PhoneHome {
        PhoneHome {
            modules: vec![
                PhoneModule::Songs {
                    key: "daily".into(),
                    title: "模块甲".into(),
                    subtitle: "副标题".into(),
                    songs: vec![song("SAME", "甲", "甲专辑"), song("M-A", "甲二", "甲专辑")],
                },
                PhoneModule::Songs {
                    key: "new".into(),
                    title: "模块乙".into(),
                    subtitle: "副标题".into(),
                    songs: vec![song("SAME", "乙", "乙专辑"), song("M-B", "乙二", "乙专辑")],
                },
            ],
        }
    }

    #[test]
    fn identical_rows_in_different_modules_do_not_share_hit_ids() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut phone = phone(shared_song_home());
        let (_, texts) = render(&ctx, &mut phone, None, vec![]);
        for (title, album, length) in [("甲", "甲专辑", 2), ("乙", "乙专辑", 2)] {
            let (action, _) = render(&ctx, &mut phone, None, click(position(&texts, title, 0)));
            let Some(Action::OnlineSong { songs, slot }) = action else {
                panic!("{title} 行没有返回歌曲");
            };
            assert_eq!(slot, 0);
            assert_eq!(songs.len(), length);
            assert_eq!(songs[0].album, album, "{title} 行命中了另一个模块");
        }
    }

    #[test]
    fn identical_row_menus_in_different_modules_add_the_clicked_song() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut phone = phone(shared_song_home());
        let now = Some(song_menu::Current {
            mid: Id::new("other"),
            playing: false,
        });
        let (_, texts) = render(&ctx, &mut phone, now, vec![]);
        let pos = position(&texts, "甲", 0);
        render(&ctx, &mut phone, now, clicks(pos, PointerButton::Secondary));
        render(&ctx, &mut phone, now, vec![]);
        let (_, texts) = render(&ctx, &mut phone, now, vec![]);
        let item = position(&texts, "下一首播放", 0);
        let (action, _) = render(&ctx, &mut phone, now, click(item));
        let Some(Action::AddToQueue { song, next: true }) = action else {
            panic!("第一行菜单没有返回下一首播放");
        };
        assert_eq!(song.album, "甲专辑");
        assert_eq!(song.mid, "SAME");
    }
}
