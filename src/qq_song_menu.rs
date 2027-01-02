//! Commands on a QQ catalog row. A menu is bound to the recording as well
//! as its slot so a late click cannot operate on the next search's rows.
use super::{Action, Hit, QqSong, Share, copy_share, search_song};
use crate::design::*;
use egui::*;

#[derive(Clone, Copy)]
pub(super) struct Current {
    pub(super) mid: Id,
    pub(super) playing: bool,
}

impl Current {
    pub(super) fn status(self, mid: &str) -> Option<bool> {
        (self.mid == Id::new(mid)).then_some(self.playing)
    }
}

#[derive(Clone, Copy)]
pub(super) enum Item<'a> {
    Song(&'a QqSong),
    Search(&'a Hit),
}
/// Shared row labels borrow the underlying result or saved song. Only an
/// actual command (e.g. a lyrics lookup) needs to own a snapshot.
pub(super) struct Fields<'a> {
    pub mid: &'a str,
    pub title: &'a str,
    pub artist: &'a str,
    pub album: &'a str,
    pub album_mid: &'a str,
}
impl<'a> Item<'a> {
    fn song(&self) -> QqSong {
        match self {
            Self::Song(song) => (*song).clone(),
            Self::Search(hit) => search_song(hit),
        }
    }
    pub(super) fn fields(self) -> Fields<'a> {
        match self {
            Self::Song(s) => Fields {
                mid: &s.mid,
                title: &s.title,
                artist: &s.artist,
                album: &s.album,
                album_mid: &s.album_mid,
            },
            Self::Search(s) => Fields {
                mid: &s.mid,
                title: &s.title,
                artist: &s.artist,
                album: &s.album,
                album_mid: &s.album_mid,
            },
        }
    }
    pub(super) fn lyrics_hit(self) -> Hit {
        match self {
            Self::Search(hit) => hit.clone(),
            Self::Song(s) => Hit {
                numeric_id: None,
                mid: s.mid.clone(),
                title: s.title.clone(),
                artist: s.artist.clone(),
                album: s.album.clone(),
                album_mid: s.album_mid.clone(),
            },
        }
    }
}

/// Same menu anchored at an explicit horizontal centre, so rows that share
/// [`crate::design::RowMetrics`] keep their overflow button on the same
/// vertical rail across pages.
pub(super) fn show_at(
    ui: &mut Ui,
    bounds: Rect,
    slot: usize,
    has_queue: bool,
    item: Item<'_>,
    menu_x: f32,
) -> Option<Action> {
    let Fields {
        mid,
        artist,
        album,
        album_mid,
        ..
    } = item.fields();
    if mid.is_empty() {
        return None;
    }
    ui.push_id(("qq-song-menu-row", slot), |ui| {
        let area = center(menu_x, bounds.center().y, 36., 36.);
        let button = hit(ui, area, ("qq-song-menu", slot, mid)).on_hover_text("更多操作");
        let popup = Popup::menu(&button);
        if ui.rect_contains_pointer(bounds) && ui.input(|i| i.pointer.secondary_clicked()) {
            Popup::open_id(ui.ctx(), popup.get_id());
        }
        let hot = button.hovered() || button.has_focus() || popup.is_open();
        if hot {
            ui.painter().circle_filled(area.center(), 15., pale(18));
        }
        if button.has_focus() {
            focus_ring_circle(ui, area.center(), 15.);
        }
        draw(
            ui,
            area.center().x,
            area.center().y,
            ICON_BUTTON,
            S::More,
            if hot { FG } else { DIM },
        );
        let mut action = None;
        popup.show(|ui| {
            let w = 180.;
            ui.set_width(w);
            ui.spacing_mut().item_spacing.y = 2.;
            if has_queue {
                if menu_item(ui, w, Some(S::PlayFill), "下一首播放", false, false).clicked() {
                    action = Some(Action::AddToQueue {
                        song: item.song(),
                        next: true,
                    });
                }
                if menu_item(ui, w, Some(S::Playlist), "加入播放队列", false, false).clicked()
                {
                    action = Some(Action::AddToQueue {
                        song: item.song(),
                        next: false,
                    });
                }
                ui.separator();
            }
            if menu_item(ui, w, Some(S::Favorites), "收藏到本机喜欢", false, false).clicked()
            {
                action = Some(Action::Favorite(item.song()));
            }
            if !artist.trim().is_empty()
                && menu_item(ui, w, Some(S::Search), "搜索歌手", false, false).clicked()
            {
                action = Some(Action::Search(artist.to_string()));
            }
            if !album_mid.is_empty()
                && menu_item(ui, w, Some(S::Music), "查看专辑", false, false).clicked()
            {
                action = Some(Action::Browse(Share::Album(album_mid.into()), album.into()));
            }
            if menu_item(ui, w, Some(S::Link), "复制歌曲链接", false, false).clicked() {
                copy_share(ui, button.id.with("copied"), &Share::Song(mid.into()));
                ui.close();
            }
            if action.is_some() {
                ui.close();
            }
        });
        action
    })
    .inner
}
