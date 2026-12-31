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

pub(super) enum Item<'a> {
    Song(&'a QqSong),
    Search(&'a Hit),
}
impl Item<'_> {
    fn song(&self) -> QqSong {
        match self {
            Self::Song(song) => (*song).clone(),
            Self::Search(hit) => search_song(hit),
        }
    }
    fn fields(&self) -> (&str, &str, &str, &str) {
        match self {
            Self::Song(s) => (&s.mid, &s.artist, &s.album, &s.album_mid),
            Self::Search(s) => (&s.mid, &s.artist, &s.album, &s.album_mid),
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
    let (mid, artist, album, album_mid) = item.fields();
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
            ui.set_min_width(168.);
            ui.spacing_mut().item_spacing.y = 3.;
            let offer = |ui: &mut Ui, text: &str| {
                ui.add(
                    Button::new(RichText::new(text).font(font(14., 1))).min_size(vec2(168., 30.)),
                )
                .clicked()
            };
            if has_queue {
                if offer(ui, "下一首播放") {
                    action = Some(Action::AddToQueue {
                        song: item.song(),
                        next: true,
                    });
                }
                if offer(ui, "加入播放队列") {
                    action = Some(Action::AddToQueue {
                        song: item.song(),
                        next: false,
                    });
                }
                ui.separator();
            }
            if offer(ui, "收藏到本机喜欢") {
                action = Some(Action::Favorite(item.song()));
            }
            if !artist.trim().is_empty() && offer(ui, "搜索歌手") {
                action = Some(Action::Search(artist.to_string()));
            }
            if !album_mid.is_empty() && offer(ui, "查看专辑") {
                action = Some(Action::Browse(Share::Album(album_mid.into()), album.into()));
            }
            if offer(ui, "复制歌曲链接") {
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
