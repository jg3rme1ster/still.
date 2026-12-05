//! Native desktop presentation. Playback and indexing outlive every view.
use crate::desktop::{Desktop, DesktopEvent, SEEK_BUTTON_SIZE, SEEK_SIDE_FRACTION};
use crate::domain::{self, Selection};
use crate::native_input::{Input, InputChanged};
use crate::native_worker::{Work, WorkResult, worker};
use crate::player::{NativePlayer, PlaybackSnapshot, PlaybackState};
use crate::updates::{Status as UpdateStatus, Updates};
use crate::{
    app::AppState,
    model::{
        Channel, ChannelVideoSort, Library, LibraryMark, LibraryNavigation, LibraryView, Mutation,
        Settings, Video,
    },
};
use anyhow::Result;
use gpui::{prelude::*, *};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::HashSet,
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Player,
    Library,
    Playlists,
    Settings,
}
#[derive(PartialEq, Eq)]
struct LibraryFilter {
    view: LibraryView,
    search: String,
    sort: ChannelVideoSort,
    show_hidden: bool,
}

enum LibraryItem {
    Channel(Channel),
    Video(Video),
}

impl LibraryItem {
    fn id(&self) -> &str {
        match self {
            Self::Channel(channel) => &channel.id,
            Self::Video(video) => &video.id,
        }
    }
}

struct LibraryResults {
    filter: LibraryFilter,
    rows: Rc<[LibraryItem]>,
    stale: bool,
}

#[derive(Clone)]
enum Dialog {
    Playlist(Option<String>, Option<String>),
    Channel,
    Video(String),
    Channels,
    ChannelActions(String),
    SaveLink,
    Confirm {
        title: String,
        message: String,
        action: Mutation,
    },
}
#[derive(Clone, Debug)]
enum Action {
    Page(Page),
    Tab(LibraryView),
    CycleChannelSort,
    Mode,
    Hide,
    Toggle,
    Next,
    Previous,
    VideoToggle,
    SeekBy(i8),
    Shuffle,
    Favorite,
    FavoriteVideo(String),
    FavoriteChannel(String),
    Play(String),
    Radio(String),
    Queue(String),
    Favorites,
    PlayFavorites,
    Channel(String),
    Playlist(String),
    PlayPlaylist(String),
    NewPlaylist,
    EditPlaylist(String),
    DeletePlaylist(String),
    FillPlaylist,
    AddTrack(String),
    Item(String, String, String),
    EditVideo(String),
    RemoveVideo(String),
    RestoreVideo(String),
    AddChannel,
    AddVideo,
    ManageChannels,
    ManageChannel(String),
    ToggleChannel(String),
    RemoveChannel(String),
    Index(Option<String>),
    IndexFull(Option<String>),
    CancelIndex,
    Hidden,
    PrevPage,
    NextPage,
    DialogPrevPage,
    DialogNextPage,
    CloseDialog,
    SaveDialog,
    Confirm,
    AddToPlaylist(String),
    PlayLink,
    Import,
    Export(Option<String>),
    Setting(&'static str),
    SaveKey,
    ClearKey,
    OpenYoutube(String),
    OpenYoutubeChannel(String),
    Update,
}

struct RadioApp {
    state: AppState,
    library: Library,
    settings: Settings,
    effective_compact: bool,
    player: NativePlayer,
    playback: PlaybackSnapshot,
    desktop: Rc<RefCell<Desktop>>,
    desktop_events: mpsc::Receiver<DesktopEvent>,
    work: mpsc::Sender<Work>,
    results: mpsc::Receiver<WorkResult>,
    revision: u64,
    refresh_pending: bool,
    quitting: bool,
    quit_error: Option<String>,
    updates: Updates,
    install_on_quit: bool,
    page: Page,
    navigation: LibraryNavigation,
    navigation_dirty: bool,
    last_navigation_save: Instant,
    playlist: Option<String>,
    favorites: bool,
    show_hidden: bool,
    library_scroll: ListState,
    library_results: Option<LibraryResults>,
    page_index: usize,
    dialog_page_index: usize,
    add_to_playlist: Option<String>,
    current: Option<Video>,
    queue: Vec<String>,
    queue_radio: bool,
    upcoming: OnceCell<Rc<[Video]>>,
    history: Vec<String>,
    failures: HashSet<String>,
    load_generation: u64,
    dialog: Option<Dialog>,
    name_input: Entity<Input>,
    search_input: Entity<Input>,
    key_input: Entity<Input>,
    _subscriptions: Vec<Subscription>,
    notice: Option<(String, Instant, bool)>,
    marquee_overflow: Rc<Cell<bool>>,
    vinyl_motion: Rc<RefCell<VinylMotion>>,
    last_position_save: Instant,
    last_ui_second: u64,
    title_started: Instant,
    seek_bounds: Bounds<Pixels>,
    volume_bounds: Bounds<Pixels>,
    dragging_seek: bool,
    stage_hovered: bool,
    dragging_volume: bool,
    last_progress: (bool, usize, usize),
    palette: Palette,
}

/// A retained angle prevents a paused or temporarily hidden record from
/// jumping back to its initial position. Only visible canvas frames advance it.
#[derive(Default)]
struct VinylMotion {
    angle: f32,
    started: Option<Instant>,
    frame_pending: bool,
}
impl VinylMotion {
    fn angle(&self) -> f32 {
        (self.angle
            + self.started.map_or(0., |start| {
                start.elapsed().as_secs_f32() * std::f32::consts::TAU / 25.
            }))
            % std::f32::consts::TAU
    }

    fn set_running(&mut self, running: bool) {
        match (running, self.started.is_some()) {
            (true, false) => self.started = Some(Instant::now()),
            (false, true) => {
                self.angle = self.angle();
                self.started = None;
            }
            _ => {}
        }
    }
}

/// Only the cached record image rotates. The circular backing is symmetric.
fn paint_vinyl(bounds: Bounds<Pixels>, angle: f32, window: &mut Window, cx: &App) {
    let center = bounds.center();
    let width = f32::from(bounds.size.width);
    let lane = (width * SEEK_SIDE_FRACTION).max(SEEK_BUTTON_SIZE);
    let diameter = px((width - lane - SEEK_BUTTON_SIZE - 16.).clamp(0., 160.));
    if diameter > px(0.) {
        let radius = diameter / 2.;
        let record = Bounds::new(center - point(radius, radius), size(diameter, diameter));
        window.paint_quad(fill(record, rgb(0x272432)).corner_radii(radius));
        let rotation = TransformationMatrix::unit()
            .translate(center.scale(window.scale_factor()))
            .rotate(radians(angle))
            .translate(
                point(px(-f32::from(center.x)), px(-f32::from(center.y)))
                    .scale(window.scale_factor()),
            );
        let _ = window.paint_svg(
            record,
            "vinyl.svg".into(),
            rotation,
            rgb(0xd0baef).into(),
            cx,
        );
    }
    // The corner equalizer shares the retained vinyl clock, including pause,
    // reduced-motion and hidden-view behavior; there is no second timer.
    for bar in 0..5 {
        let height = 5. + (angle * 25. + bar as f32 * 1.15).sin().abs() * 12.;
        window.paint_quad(
            fill(
                Bounds::new(
                    point(
                        bounds.right() - px(40. - bar as f32 * 5.),
                        bounds.bottom() - px(25. + height / 2.),
                    ),
                    size(px(2.), px(height)),
                ),
                rgb(0xb7a3ff),
            )
            .corner_radii(px(1.)),
        );
    }
}

#[derive(Clone, Copy)]
struct Palette {
    bg: u32,
    panel: u32,
    raised: u32,
    line: u32,
    text: u32,
    muted: u32,
    accent: u32,
    soft: u32,
}
impl Palette {
    fn dark() -> Self {
        Self {
            bg: 0x101019,
            panel: 0x171620,
            raised: 0x22202f,
            line: 0x302c40,
            text: 0xf0edfa,
            muted: 0x9a93ac,
            accent: 0xb7a3ff,
            soft: 0x302544,
        }
    }
    fn light() -> Self {
        Self {
            bg: 0xf5f3f9,
            panel: 0xffffff,
            raised: 0xece8f2,
            line: 0xded7e8,
            text: 0x282334,
            muted: 0x787081,
            accent: 0x7650bd,
            soft: 0xe9ddfa,
        }
    }
}

fn time(seconds: f64) -> String {
    let n = seconds.max(0.).floor() as u64;
    if n >= 3600 {
        format!("{}:{:02}:{:02}", n / 3600, n / 60 % 60, n % 60)
    } else {
        format!("{}:{:02}", n / 60, n % 60)
    }
}
fn channel_name(library: &Library, video: &Video) -> String {
    video
        .channel_id
        .as_ref()
        .and_then(|id| library.channels.iter().find(|c| &c.id == id))
        .map(|c| c.name.clone())
        .unwrap_or_default()
}
impl RadioApp {
    fn notice(&mut self, text: impl Into<String>, error: bool) {
        self.notice = Some((text.into(), Instant::now(), error));
    }
    fn send(&mut self, work: Work) {
        if self.quitting {
            return;
        }
        if self.work.send(work).is_err() {
            self.notice("Die Bibliothek ist nicht erreichbar.", true);
        }
    }
    fn save_settings(&mut self) {
        self.send(Work::Settings(self.settings.clone()));
    }
    fn mutate(&mut self, action: Mutation) {
        self.send(Work::Mutate(action));
    }
    fn selection(&self, cx: &App) -> Selection {
        let browsing = self.page == Page::Library;
        let singles = browsing && self.navigation.current == LibraryView::Singles;
        Selection {
            channel_id: self
                .navigation
                .current
                .channel()
                .filter(|_| browsing)
                .map(str::to_owned),
            channel_sort: self.settings.channel_video_sort,
            search: if browsing {
                self.search_input.read(cx).value().to_owned()
            } else {
                String::new()
            },
            show_hidden: browsing && self.show_hidden,
            exclude_live: !browsing || self.navigation.current.channel().is_none() && !singles,
            saved_links_only: singles,
            ..Default::default()
        }
    }
    fn selected(&self, cx: &App) -> Vec<Video> {
        domain::select_videos(&self.library, &self.selection(cx))
            .into_iter()
            .filter(|video| {
                domain::can_play(video) || self.show_hidden && (video.removed || video.blocked)
            })
            .collect()
    }
    fn radios(&self, cx: &App) -> Vec<Video> {
        domain::select_videos(
            &self.library,
            &Selection {
                live_only: true,
                search: self.search_input.read(cx).value().to_owned(),
                show_hidden: self.show_hidden,
                ..Default::default()
            },
        )
    }
    fn playlist_videos(&self, id: &str) -> Vec<Video> {
        domain::select_videos(
            &self.library,
            &Selection {
                playlist_id: Some(id.into()),
                ..Default::default()
            },
        )
    }
    fn queue_videos(&self) -> Vec<Video> {
        domain::resolve_queue(
            &self.library,
            &self.queue,
            &self.failures,
            self.current.as_ref(),
        )
        .into_iter()
        .filter(|v| !self.queue_radio || v.live_status == "live")
        .collect()
    }
    fn save_position(&mut self) {
        if self.quitting {
            return;
        }
        if let Some(video) = &self.current {
            if self.playback.video_id == video.id
                && self.playback.generation == self.load_generation
            {
                let position = if video.live_status != "none"
                    || self.playback.is_live
                    || self.playback.duration > 0.
                        && self.playback.position >= self.playback.duration - 8.
                {
                    0.
                } else {
                    self.playback.position
                };
                self.send(Work::Position(video.id.clone(), position));
            }
        }
    }
    fn begin_quit(&mut self, cx: &App) {
        if self.quitting {
            return;
        }
        self.flush_navigation(cx);
        let latest = self.player.snapshot();
        let snapshot = if latest.video_id == self.playback.video_id
            && latest.generation == self.load_generation
        {
            &latest
        } else {
            &self.playback
        };
        let position = self.current.as_ref().and_then(|video| {
            (snapshot.video_id == video.id && snapshot.generation == self.load_generation).then(
                || {
                    let seconds = if video.live_status != "none"
                        || snapshot.is_live
                        || snapshot.duration > 0. && snapshot.position >= snapshot.duration - 8.
                    {
                        0.
                    } else {
                        snapshot.position
                    };
                    (video.id.clone(), seconds)
                },
            )
        });
        self.quitting = true;
        self.quit_error = None;
        self.dialog = None;
        self.dragging_seek = false;
        self.dragging_volume = false;
        self.state.cancel_index();
        let _ = self.player.stop();
        if self.work.send(Work::FlushQuit(position)).is_err() {
            self.quitting = false;
            self.install_on_quit = false;
            self.notice(
                "Änderungen konnten nicht abschließend gespeichert werden.",
                true,
            );
        }
    }
    fn play(&mut self, video: Video, remember: bool) {
        self.upcoming.take();
        if !domain::can_play(&video) || self.failures.contains(&video.id) {
            return;
        }
        self.save_position();
        if remember {
            if let Some(old) = &self.current {
                if old.id != video.id {
                    self.history.push(old.id.clone());
                }
            }
        }
        let position = if video.live_status == "none" {
            video.position
        } else {
            0.
        };
        match self.player.load(&video.id, position) {
            Ok(generation) => {
                self.current = Some(video);
                self.load_generation = generation;
                self.title_started = Instant::now();
            }
            Err(error) => self.notice(error.to_string(), true),
        }
    }
    fn start_queue(&mut self, list: Vec<Video>, id: Option<&str>, radio: bool) {
        self.upcoming.take();
        // Explicit selections are retries. Automatic advancing keeps failures
        // excluded, so an unavailable station cannot cause an endless loop.
        for video in &list {
            self.failures.remove(&video.id);
        }
        let list: Vec<_> = list
            .into_iter()
            .filter(|v| {
                domain::can_play(v)
                    && !self.failures.contains(&v.id)
                    && (!radio || v.live_status == "live")
            })
            .collect();
        let chosen = id
            .and_then(|id| list.iter().find(|v| v.id == id))
            .or_else(|| if id.is_none() { list.first() } else { None })
            .cloned();
        if let Some(video) = chosen {
            self.queue = list.iter().map(|v| v.id.clone()).collect();
            self.queue_radio = radio;
            self.history.clear();
            self.play(video, false);
        } else {
            self.notice("Keine abspielbaren Titel", false);
        }
    }
    fn next(&mut self) {
        let list = self.queue_videos();
        if list.is_empty() {
            if self.queue_radio {
                self.current = None;
                self.queue.clear();
                self.upcoming.take();
            }
            let _ = self.player.stop();
            return;
        }
        let current = self.current.as_ref().map(|v| v.id.as_str());
        let at = list.iter().position(|v| Some(v.id.as_str()) == current);
        let index = if self.settings.shuffle && list.len() > 1 {
            let seed = Instant::now().elapsed().as_nanos() as usize
                ^ std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .subsec_nanos() as usize;
            let mut index = seed % (list.len() - 1);
            if at.is_some_and(|at| index >= at) {
                index += 1;
            }
            index
        } else {
            at.map(|i| (i + 1) % list.len()).unwrap_or(0)
        };
        self.play(list[index].clone(), true);
    }
    fn previous(&mut self) {
        let list = self.queue_videos();
        while let Some(id) = self.history.pop() {
            if let Some(video) = list.iter().find(|v| v.id == id) {
                self.play(video.clone(), false);
                return;
            }
        }
        if !list.is_empty() {
            let at = list
                .iter()
                .position(|v| self.current.as_ref().is_some_and(|c| c.id == v.id))
                .unwrap_or(0);
            self.play(list[(at + list.len() - 1) % list.len()].clone(), false);
        }
    }
    fn toggle(&mut self, cx: &App) -> Result<()> {
        if let Some(video) = self.current.clone() {
            self.failures.remove(&video.id);
            if self.playback.video_id == video.id
                && self.playback.generation == self.load_generation
                && matches!(
                    self.playback.state,
                    PlaybackState::Playing | PlaybackState::Paused | PlaybackState::Loading
                )
            {
                self.player.toggle()?;
            } else {
                self.play(video, false);
            }
        } else if self.page == Page::Playlists && self.favorites {
            self.start_queue(domain::favorite_videos(&self.library), None, false);
        } else if self.page == Page::Library && self.navigation.current == LibraryView::Radio {
            self.start_queue(self.radios(cx), None, true);
        } else if let Some(id) = self
            .playlist
            .clone()
            .filter(|_| self.page == Page::Playlists)
        {
            self.start_queue(self.playlist_videos(&id), None, false);
        } else {
            self.start_queue(self.selected(cx), None, false);
        }
        Ok(())
    }
    fn reconcile(&mut self, cx: &mut Context<Self>) {
        self.upcoming.take();
        if self
            .navigation
            .current
            .channel()
            .is_some_and(|id| !self.library.channels.iter().any(|c| c.id == id))
        {
            self.change_view(LibraryView::Channels, cx);
        }
        self.navigation_dirty |= self.navigation.prune(&self.library.channels);
        if let Some(results) = &mut self.library_results {
            results.stale = true;
        }
        self.dialog_page_index = self
            .dialog_page_index
            .min(self.library.channels.len().saturating_sub(1) / 30);
        if self.favorites && domain::favorite_videos(&self.library).is_empty() {
            self.favorites = false;
            self.playlist = None;
            self.page_index = 0;
        }
        let Some(current) = self.current.as_ref() else {
            return;
        };
        if let Some(video) = self.library.videos.iter().find(|v| v.id == current.id) {
            if domain::can_play(video) && (!self.queue_radio || video.live_status == "live") {
                self.current = Some(video.clone());
                return;
            }
        } else if current.channel_id.is_none() {
            return;
        }
        self.current = None;
        let _ = self.player.stop();
    }
    fn open_dialog(&mut self, dialog: Dialog, value: String, cx: &mut Context<Self>) {
        let placeholder = match &dialog {
            Dialog::SaveLink => "YouTube-Videolink",
            Dialog::Channel => "YouTube-Kanallink",
            _ => "Name",
        };
        self.name_input.update(cx, |input, cx| {
            input.set_placeholder(placeholder);
            input.set(value, cx);
        });
        self.dialog = Some(dialog);
    }
    fn remember_list(&mut self, cx: &App) {
        if self.page != Page::Library {
            return;
        }
        let Some(results) = &self.library_results else {
            return;
        };
        let search = self.search_input.read(cx).value();
        let same_filter = results.filter.search == search.trim().to_lowercase()
            && results.filter.show_hidden == self.show_hidden
            && results.filter.sort == self.settings.channel_video_sort;
        let offset = self.library_scroll.logical_scroll_top();
        let index = offset.item_ix.min(results.rows.len().saturating_sub(1));
        let scrolled = same_filter
            && !results.rows.is_empty()
            && (index > 0 || offset.offset_in_item > px(0.));
        self.navigation_dirty |= self.navigation.remember(LibraryMark {
            search: search.to_owned(),
            hidden: self.show_hidden,
            top_id: scrolled.then(|| results.rows[index].id().to_owned()),
            index: if scrolled { index } else { 0 },
            inset: if scrolled {
                f32::from(offset.offset_in_item)
            } else {
                0.
            },
        });
    }

    fn flush_navigation(&mut self, cx: &App) {
        self.remember_list(cx);
        if self.navigation_dirty {
            self.send(Work::Navigation(self.navigation.clone()));
            self.navigation_dirty = false;
        }
    }

    fn change_view(&mut self, view: LibraryView, cx: &mut Context<Self>) {
        if self.navigation.current == view {
            return;
        }
        self.remember_list(cx);
        self.navigation.current = view;
        self.navigation_dirty = true;
        self.library_results = None;
        let mark = self.navigation.mark().cloned().unwrap_or_default();
        self.show_hidden = mark.hidden;
        self.search_input.update(cx, |input, cx| {
            input.set_placeholder(self.navigation.current.placeholder());
            input.set(mark.search, cx);
        });
    }
    fn act(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        let result: Result<()> = (|| {
            match action {
                Action::Page(page) => {
                    self.remember_list(cx);
                    self.page = page;
                    self.page_index = 0;
                    self.favorites = false;
                    if page == Page::Playlists { self.playlist = None; }
                    if page != Page::Library {
                        self.add_to_playlist = None;
                    }
                }
                Action::Tab(tab) => {
                    self.change_view(tab, cx);
                    self.page = Page::Library;
                }
                Action::CycleChannelSort => {
                    self.settings.channel_video_sort = self.settings.channel_video_sort.next();
                    self.save_settings();
                }
                Action::Mode => {
                    let compact = !self.desktop.borrow().compact();
                    self.desktop.borrow_mut().set_compact(compact)?;
                    self.settings.compact = compact;
                    self.save_settings();
                }
                Action::Hide => self.desktop.borrow_mut().hide()?,
                Action::Toggle => self.toggle(cx)?,
                Action::Next => self.next(),
                Action::Previous => self.previous(),
                Action::VideoToggle => {
                    self.settings.video_visible = !self.settings.video_visible;
                    self.save_settings();
                }
                Action::SeekBy(seconds) => {
                    if self.can_seek() {
                        self.player.seek_by(self.load_generation, f64::from(seconds))?;
                    }
                }
                Action::Shuffle => {
                    self.settings.shuffle = !self.settings.shuffle;
                    self.save_settings();
                }
                Action::Favorite => {
                    if let Some(video) = &self.current {
                        self.mutate(Mutation::ToggleFavorite { video_id: video.id.clone() });
                    }
                }
                Action::FavoriteVideo(video_id) => self.mutate(Mutation::ToggleFavorite { video_id }),
                Action::FavoriteChannel(id) => self.mutate(Mutation::ToggleChannelFavorite { id }),
                Action::Play(id) => {
                    let videos = if self.page == Page::Playlists && self.favorites {
                        domain::favorite_videos(&self.library)
                    } else if self.page == Page::Playlists {
                        self.playlist.as_ref().map(|id| self.playlist_videos(id)).unwrap_or_default()
                    } else {
                        self.selected(cx)
                    };
                    self.start_queue(videos, Some(&id), false);
                }
                Action::Radio(id) => self.start_queue(self.radios(cx), Some(&id), true),
                Action::Queue(id) => {
                    self.failures.remove(&id);
                    if let Some(video) = self.queue_videos().into_iter().find(|v| v.id == id) {
                        self.play(video, true);
                    }
                }
                Action::Favorites => {
                    self.remember_list(cx);
                    self.favorites = true;
                    self.playlist = None;
                    self.page = Page::Playlists;
                    self.add_to_playlist = None;
                }
                Action::PlayFavorites => self.start_queue(domain::favorite_videos(&self.library), None, false),
                Action::Channel(id) => {
                    self.change_view(LibraryView::Channel(id), cx);
                    self.page = Page::Library;
                    self.dialog = None;
                }
                Action::Playlist(id) => {
                    self.favorites = false;
                    self.remember_list(cx);
                    self.playlist = Some(id);
                    self.page = Page::Playlists;
                    self.add_to_playlist = None;
                    self.page_index = 0;
                }
                Action::PlayPlaylist(id) => self.start_queue(self.playlist_videos(&id), None, false),
                Action::NewPlaylist => {
                    let video = if let Some(Dialog::Video(id)) = &self.dialog { Some(id.clone()) } else { None };
                    self.open_dialog(Dialog::Playlist(None, video), String::new(), cx);
                }
                Action::EditPlaylist(id) => {
                    if let Some(playlist) = self.library.playlists.iter().find(|p| p.id == id).cloned() {
                        self.open_dialog(Dialog::Playlist(Some(id), None), playlist.name, cx);
                    }
                }
                Action::DeletePlaylist(id) => self.dialog = Some(Dialog::Confirm {
                    title: "Playlist entfernen?".into(),
                    message: "Die Titel bleiben in deiner Bibliothek.".into(),
                    action: Mutation::DeletePlaylist { id },
                }),
                Action::FillPlaylist => {
                    self.add_to_playlist = self.playlist.clone();
                    self.change_view(LibraryView::Channels, cx);
                    self.page = Page::Library;
                }
                Action::AddTrack(id) => {
                    if let Some(target) = &self.add_to_playlist {
                        self.mutate(Mutation::PlaylistItem { playlist_id: target.clone(), video_id: id, action: "add".into() });
                    }
                }
                Action::Item(playlist_id, video_id, action) =>
                    self.mutate(Mutation::PlaylistItem { playlist_id, video_id, action }),
                Action::EditVideo(id) => self.dialog = Some(Dialog::Video(id)),
                Action::RemoveVideo(video_id) => self.dialog = Some(Dialog::Confirm {
                    title: "Titel entfernen?".into(),
                    message: "Der Titel wird ausgeblendet. Über „Entfernte anzeigen“ kannst du ihn wiederherstellen.".into(),
                    action: Mutation::RemoveVideo { video_id },
                }),
                Action::RestoreVideo(id) => { self.send(Work::Restore(id)); self.dialog = None; }
                Action::AddChannel => self.open_dialog(Dialog::Channel, String::new(), cx),
                Action::AddVideo => self.open_dialog(Dialog::SaveLink, String::new(), cx),
                Action::ManageChannels => { self.dialog_page_index = 0; self.dialog = Some(Dialog::Channels); }
                Action::ManageChannel(id) => self.dialog = Some(Dialog::ChannelActions(id)),
                Action::ToggleChannel(id) => self.send(Work::ChannelEnabled(id)),
                Action::RemoveChannel(id) => self.dialog = Some(Dialog::Confirm {
                    title: "Kanal entfernen?".into(),
                    message: "Die Kanaltitel werden entfernt. Einzeln gespeicherte und importierte Videos bleiben erhalten.".into(),
                    action: Mutation::RemoveChannel { id },
                }),
                Action::Index(id) => { self.state.start_index(id, false)?; self.dialog = None; }
                Action::IndexFull(id) => { self.state.start_index(id, true)?; self.dialog = None; }
                Action::CancelIndex => self.state.cancel_index(),
                Action::Hidden => self.show_hidden = !self.show_hidden,
                Action::PrevPage => self.page_index = self.page_index.saturating_sub(1),
                Action::NextPage => self.page_index += 1,
                Action::DialogPrevPage => self.dialog_page_index = self.dialog_page_index.saturating_sub(1),
                Action::DialogNextPage => self.dialog_page_index = (self.dialog_page_index + 1).min(self.library.channels.len().saturating_sub(1) / 30),
                Action::CloseDialog => self.dialog = None,
                Action::Confirm => {
                    if let Some(Dialog::Confirm { action, .. }) = self.dialog.take() { self.mutate(action); }
                }
                Action::AddToPlaylist(id) => {
                    if let Some(Dialog::Video(video_id)) = &self.dialog {
                        self.mutate(Mutation::PlaylistItem { playlist_id: id, video_id: video_id.clone(), action: "add".into() });
                        self.dialog = None;
                    }
                }
                Action::SaveDialog | Action::PlayLink => {
                    let value = self.name_input.read(cx).value().trim().to_owned();
                    if value.is_empty() { anyhow::bail!("Bitte einen Wert eingeben."); }
                    let adding_channel = matches!(self.dialog, Some(Dialog::Channel));
                    match self.dialog.clone() {
                        Some(Dialog::Playlist(Some(id), _)) => self.send(Work::RenamePlaylist(id, value)),
                        Some(Dialog::Playlist(None, video)) => self.send(Work::NewPlaylist(value, "manual".into(), None, video)),
                        Some(Dialog::Channel) => self.mutate(Mutation::AddChannel { url: value, category_id: None }),
                        Some(Dialog::SaveLink) if matches!(action, Action::SaveDialog) => {
                            let id = crate::input::video_id(&value)?;
                            self.change_view(LibraryView::Singles, cx);
                            self.search_input.update(cx, |input, cx| input.set("", cx));
                            self.send(Work::SaveLink(id));
                        }
                        Some(Dialog::SaveLink) => {
                            let id = crate::input::video_id(&value)?;
                            let video = self.library.videos.iter().find(|v| v.id == id).cloned().unwrap_or(Video {
                                id: id.clone(), channel_id: None, title: format!("YouTube · {id}"), duration: 0,
                                published_at: None, channel_position: None,
                                live_status: "none".into(), embeddable: true, category_id: None, own_category_id: None,
                                favorite: false, blocked: false, removed: false, position: 0., last_played: 0,
                            });
                            self.start_queue(vec![video], Some(&id), false);
                            self.remember_list(cx);
                            self.page = Page::Player;
                        }
                        _ => {}
                    }
                    self.dialog = if adding_channel { self.dialog_page_index = 0; Some(Dialog::Channels) } else { None };
                }
                Action::Import => self.send(Work::Import),
                Action::Export(id) => self.send(Work::Export(id)),
                Action::SaveKey => {
                    let key = self.key_input.read(cx).value().to_owned();
                    self.send(Work::SaveKey(key));
                    self.key_input.update(cx, |input, cx| input.set("", cx));
                }
                Action::ClearKey => self.send(Work::ClearKey),
                Action::Update => match &self.updates.status {
                    UpdateStatus::Available(_) => self.updates.download(),
                    UpdateStatus::Ready(_) => {
                        self.install_on_quit = true;
                        self.begin_quit(cx);
                    }
                    UpdateStatus::Checking | UpdateStatus::Downloading => {}
                    _ => self.updates.check(),
                },
                Action::OpenYoutube(id) => {
                    crate::app::open_youtube(&id)?;
                    self.dialog = None;
                }
                Action::OpenYoutubeChannel(url) => {
                    crate::app::open_youtube_channel(&url)?;
                    self.dialog = None;
                }
                Action::Setting(key) => {
                    match key {
                        "theme" => self.settings.theme = match self.settings.theme.as_str() { "dark" => "light", "light" => "auto", _ => "dark" }.into(),
                        "index" => self.settings.index_backend = if self.settings.index_backend == "yt_dlp" { "api" } else { "yt_dlp" }.into(),
                        "limit" => self.settings.max_videos = match self.settings.max_videos { 50 => 200, 200 => 1000, 1000 => 0, _ => 50 },
                        "live" => self.settings.include_live = !self.settings.include_live,
                        "top" => {
                            self.settings.always_on_top = !self.settings.always_on_top;
                            self.desktop.borrow_mut().set_always_on_top(self.settings.always_on_top)?;
                        }
                        _ => {}
                    }
                    self.save_settings();
                }
            }
            Ok(())
        })();
        if let Err(error) = result {
            self.notice(error.to_string(), true);
        }
        if matches!(
            self.dialog,
            Some(Dialog::Playlist(..) | Dialog::Channel | Dialog::SaveLink)
        ) {
            window.focus(&self.name_input.focus_handle(cx));
        }
        cx.notify();
    }
    fn tick(&mut self, cx: &mut Context<Self>) {
        let mut dirty = false;
        let result = self.desktop.borrow_mut().tick();
        if let Err(error) = result {
            self.notice(error.to_string(), true);
            dirty = true;
        }
        while let Ok(event) = self.desktop_events.try_recv() {
            dirty = true;
            if self.quitting
                && !matches!(
                    event,
                    DesktopEvent::Quit | DesktopEvent::Activate | DesktopEvent::Error(_)
                )
            {
                continue;
            }
            match event {
                DesktopEvent::TogglePlayback => {
                    if let Err(error) = self.toggle(cx) {
                        self.notice(error.to_string(), true);
                    }
                }
                DesktopEvent::Previous => self.previous(),
                DesktopEvent::Next => self.next(),
                DesktopEvent::WindowMode(compact) => {
                    if self.desktop.borrow().pinned() {
                        self.settings.compact = compact;
                        self.save_settings();
                    }
                }
                DesktopEvent::Activate => {
                    let _ = self.desktop.borrow_mut().show(self.settings.compact);
                }
                DesktopEvent::Quit => {
                    self.begin_quit(cx);
                }
                DesktopEvent::Error(message) => self.notice(message, true),
            }
        }
        while let Ok(result) = self.results.try_recv() {
            dirty = true;
            match result {
                WorkResult::Library(library) => {
                    self.library = library;
                    self.reconcile(cx);
                }
                WorkResult::Refreshed(library) => {
                    self.library = library;
                    self.refresh_pending = false;
                    self.reconcile(cx);
                }
                WorkResult::Notice(message) => self.notice(message, false),
                WorkResult::Error(message) => {
                    self.refresh_pending = false;
                    if self.quitting {
                        self.quit_error = Some(message.clone());
                    }
                    self.notice(message, true);
                }
                WorkResult::Flushed(result) => {
                    let error = result.err().or_else(|| self.quit_error.take());
                    if let Some(error) = error {
                        self.quitting = false;
                        self.install_on_quit = false;
                        self.notice(
                            format!("Speichern vor dem Beenden fehlgeschlagen: {error}"),
                            true,
                        );
                    } else if self.quitting {
                        if self.install_on_quit {
                            if let Err(error) = self.updates.launch() {
                                self.quitting = false;
                                self.install_on_quit = false;
                                self.notice(format!("Update konnte nicht starten: {error}"), true);
                                cx.notify();
                                return;
                            }
                        }
                        cx.quit();
                        return;
                    }
                }
                WorkResult::Done => {}
            }
        }
        if self.quitting {
            if dirty && self.desktop.borrow().visible() {
                cx.notify();
            }
            return;
        }
        if self.last_navigation_save.elapsed() >= Duration::from_secs(2) {
            self.flush_navigation(cx);
            self.last_navigation_save = Instant::now();
        }
        if self.updates.tick() {
            dirty = true;
            match &self.updates.status {
                UpdateStatus::Available(package) => {
                    self.notice(
                        format!("still. {} ist unter Optionen verfügbar.", package.version),
                        false,
                    );
                }
                UpdateStatus::Ready(_) => {
                    self.install_on_quit = true;
                    self.begin_quit(cx);
                }
                _ => {}
            }
        }
        // Record the revision before the read. An index commit occurring while
        // that read is in flight must trigger a subsequent refresh.
        let revision = self.state.revision();
        if revision != self.revision && !self.refresh_pending {
            self.revision = revision;
            self.refresh_pending = true;
            self.send(Work::Refresh);
        }
        let snapshot = self.player.snapshot();
        if snapshot.state != self.playback.state
            || snapshot.video_id != self.playback.video_id
            || snapshot.error != self.playback.error
            || snapshot.generation != self.playback.generation
            || snapshot.seekable != self.playback.seekable
            || snapshot.has_video != self.playback.has_video
            || snapshot.is_live != self.playback.is_live
        {
            dirty = true;
            let matching = self
                .current
                .as_ref()
                .is_some_and(|v| v.id == snapshot.video_id)
                && snapshot.generation == self.load_generation;
            let ended = matching
                && snapshot.state == PlaybackState::Ended
                && (self.playback.state != PlaybackState::Ended
                    || snapshot.generation != self.playback.generation);
            let failed = matching
                && snapshot.state == PlaybackState::Error
                && (self.playback.state != PlaybackState::Error
                    || snapshot.generation != self.playback.generation);
            self.playback = snapshot.clone();
            if ended || failed {
                self.upcoming.take();
            }
            if ended {
                if self.queue_radio {
                    if let Some(video) = &self.current {
                        self.failures.insert(video.id.clone());
                    }
                }
                self.next();
            }
            if failed {
                if let Some(error) = snapshot.error.clone() {
                    self.notice(error, true);
                }
                if let Some(video) = &self.current {
                    self.failures.insert(video.id.clone());
                }
                if !self.queue_videos().is_empty() {
                    self.next();
                }
            }
        }
        self.playback = snapshot;
        if !self.can_seek() {
            self.dragging_seek = false;
        }
        let stage_hovered = self.can_seek()
            && self.dialog.is_none()
            && self.notice.is_none()
            && (!self.effective_compact || self.page == Page::Player)
            && self.desktop.borrow().pointer_over_stage();
        if self.stage_hovered != stage_hovered {
            self.stage_hovered = stage_hovered;
            dirty = true;
        }
        // Hidden views do not keep animation timers alive. Pausing preserves
        // the current angle, so returning to the player never resets the disc.
        if !self.vinyl_can_animate() {
            self.vinyl_motion.borrow_mut().set_running(false);
        }
        if let Some(current) = self.current.as_mut() {
            if current.id == self.playback.video_id
                && !self.playback.title.is_empty()
                && current.title.starts_with("YouTube · ")
            {
                current.title = self.playback.title.clone();
                dirty = true;
            }
        }
        if self.last_position_save.elapsed() > Duration::from_secs(15)
            && self.playback.state == PlaybackState::Playing
        {
            self.save_position();
            self.last_position_save = Instant::now();
        }
        let progress = self.state.progress();
        let fingerprint = (
            progress.running,
            progress.finished_channels,
            progress.saved_videos,
        );
        if self.last_progress.0 && !progress.running {
            let message = if let Some(error) = progress.errors.first() {
                error.clone()
            } else if progress.cancelled {
                "Abgleich abgebrochen".into()
            } else {
                match progress.saved_videos {
                    0 => "Keine neuen Titel".into(),
                    1 => "1 neuer Titel".into(),
                    count => format!("{count} neue Titel"),
                }
            };
            self.notice(message, !progress.errors.is_empty());
        }
        if fingerprint != self.last_progress {
            self.last_progress = fingerprint;
            dirty = true;
        }
        if self.notice.as_ref().is_some_and(|(_, when, error)| {
            when.elapsed() > Duration::from_secs(if *error { 10 } else { 4 })
        }) {
            self.notice = None;
            dirty = true;
        }
        if self.desktop.borrow().visible() {
            let second = self.playback.position as u64;
            if second != self.last_ui_second {
                self.last_ui_second = second;
                dirty = true;
            }
            if self.desktop.borrow().animations_enabled()
                && self.effective_compact
                && self.page != Page::Player
                && self.current.is_some()
                && self.marquee_overflow.get()
            {
                dirty = true;
            }
            if dirty {
                cx.notify();
            }
        }
    }
}

impl Render for RadioApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.palette = if self.settings.theme == "light"
            || self.settings.theme == "auto"
                && matches!(
                    window.appearance(),
                    WindowAppearance::Light | WindowAppearance::VibrantLight
                ) {
            Palette::light()
        } else {
            Palette::dark()
        };
        let p = self.palette;
        // Native windows are clamped to the monitor work area. Keep all views
        // reachable at high DPI without overwriting the chosen window mode.
        self.effective_compact =
            self.desktop.borrow().compact() || window.viewport_size().width < px(900.);
        let compact = self.effective_compact;
        if !self.video_visible() {
            self.desktop.borrow_mut().hide_video();
        }
        let body = if compact {
            if self.page == Page::Player {
                self.player_view(cx)
            } else {
                self.content_view(cx)
            }
        } else {
            div()
                .flex()
                .size_full()
                .min_h_0()
                .child(
                    div()
                        .w(px(160.))
                        .flex_shrink_0()
                        .p_3()
                        .bg(rgb(p.panel))
                        .border_r_1()
                        .border_color(rgb(p.line))
                        .child(self.navigation(false, cx)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .child(self.content_view(cx)),
                )
                .child(
                    div()
                        .w(px(390.))
                        .flex_shrink_0()
                        .border_l_1()
                        .border_color(rgb(p.line))
                        .child(self.player_view(cx)),
                )
                .into_any_element()
        };
        let mut root = div()
            .id("still-root")
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .overflow_hidden()
            .font_family("Segoe UI")
            .text_size(px(13.))
            .bg(rgb(p.bg))
            .text_color(rgb(p.text))
            // Let the control under the pointer scroll first, then acknowledge
            // the wheel to Windows, including when that control is at an end.
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.dialog = None;
                    cx.notify();
                }
                if event.keystroke.key == "tab" {
                    if event.keystroke.modifiers.shift {
                        window.focus_prev();
                    } else {
                        window.focus_next();
                    }
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .h(px(56.))
                    .flex_shrink_0()
                    .px_5()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(rgb(p.line))
                    .bg(rgb(p.panel))
                    .child(
                        div()
                            .id("header-drag")
                            .flex_1()
                            .h_full()
                            .flex()
                            .items_center()
                            .when(self.dialog.is_none() && !self.quitting, |header| {
                                header.window_control_area(WindowControlArea::Drag)
                            })
                            .text_size(px(24.))
                            .font_weight(FontWeight::BOLD)
                            .child("still")
                            .child(div().text_color(rgb(p.accent)).child(".")),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .child(self.icon_button(
                                "expand",
                                if self.desktop.borrow().compact() {
                                    "Vollansicht"
                                } else {
                                    "Kompakt"
                                },
                                Action::Mode,
                                false,
                                cx,
                            ))
                            .child(self.icon_button("hide", "Ins Tray", Action::Hide, false, cx)),
                    ),
            )
            .child(div().flex_1().min_h_0().child(body));
        if compact && self.page != Page::Player && self.current.is_some() {
            root = root.child(self.mini_player(window, cx));
        }
        let progress = self.state.progress();
        if progress.running {
            root = root.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_4()
                    .py_2()
                    .bg(rgb(p.soft))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().text_size(px(11.)).child(progress.channel))
                            .child(div().text_size(px(10.)).text_color(rgb(p.muted)).child(
                                format!(
                                    "{}/{} Kanäle · {} neu",
                                    progress.finished_channels,
                                    progress.total_channels,
                                    progress.saved_videos
                                ),
                            )),
                    )
                    .child(self.button("Abbrechen", Action::CancelIndex, false, cx)),
            );
        }
        if compact {
            root = root.child(self.navigation(true, cx));
        }
        if let Some((message, _, error)) = &self.notice {
            root = root.child(
                div()
                    .absolute()
                    .top(px(62.))
                    .left_4()
                    .right_4()
                    .p_3()
                    .rounded_lg()
                    .shadow_lg()
                    .bg(rgb(if *error { 0x593042 } else { p.soft }))
                    .text_color(rgb(if *error { 0xffdddd } else { p.text }))
                    .text_size(px(12.))
                    .child(message.clone()),
            );
        }
        if self.dialog.is_some() {
            root = root.child(self.dialog_view(window, cx));
        }
        if self.quitting {
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(rgba(0x101019ee))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(0xf0edfa))
                    .occlude()
                    .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child("Änderungen werden gespeichert …"),
            );
        }
        root
    }
}

struct Hint(String);
impl Render for Hint {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(rgb(0x343044))
            .text_color(rgb(0xffffff))
            .text_size(px(11.))
            .child(self.0.clone())
    }
}
struct Icons;
impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if path == "vinyl.svg" {
            return Ok(Some(include_bytes!("../icons/vinyl.svg").as_slice().into()));
        }
        let fill = if matches!(path, "star-filled" | "heart-filled") {
            "white"
        } else {
            "none"
        };
        let path = match path {
            "play" => "<path d='M8 5l11 7-11 7z'/>",
            "pause" => "<path d='M8 5v14M16 5v14'/>",
            "next" => "<path d='M5 5l10 7-10 7zM19 5v14'/>",
            "previous" => "<path d='M19 5L9 12l10 7zM5 5v14'/>",
            "seek-back" | "seek-forward" => {
                // Mirror the arc alone so both 15s stay upright.
                let flip = if path == "seek-forward" {
                    "translate(24 0) scale(-1 1)"
                } else {
                    ""
                };
                return Ok(Some(format!(
                    "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='white' stroke-linecap='round' stroke-linejoin='round'><path transform='{flip}' stroke-width='1.65' d='M3.65 13.9A8.4 8.4 0 1 0 12 4.15H9m2.8-2.7-3 2.7 3 2.75'/><path stroke-width='1.35' d='m7.8 11.1 1.6-1.15v5.55m6.1-5.5h-3.25l-.2 2.35c.45-.25.95-.35 1.55-.35 2.65 0 2.65 3.65.05 3.65-.75 0-1.4-.2-1.9-.65'/></svg>"
                ).into_bytes().into()));
            }
            "library" => "<path d='M5 4v16M10 4v16M15 4l4 16'/>",
            "playlist" => "<path d='M4 6h12M4 11h12M4 16h7M18 15v6m-3-3h6'/>",
            "settings" => {
                "<path d='M4 6h16M4 12h16M4 18h16'/><circle cx='9' cy='6' r='2'/><circle cx='15' cy='12' r='2'/><circle cx='8' cy='18' r='2'/>"
            }
            "radio" => {
                "<circle cx='12' cy='12' r='2'/><path d='M7 7a7 7 0 000 10m10-10a7 7 0 010 10M4 4a12 12 0 000 16m16-16a12 12 0 010 16'/>"
            }
            "video" => {
                "<rect x='3' y='5' width='13' height='14' rx='3'/><path d='M16 9l5-3v12l-5-3'/>"
            }
            "heart" | "heart-filled" => {
                "<path d='M12 20S3 14 3 8a5 5 0 019-3 5 5 0 019 3c0 6-9 12-9 12z'/>"
            }
            "external" => {
                "<path d='M14 4h6v6m0-6-10 10M10 5H6a2 2 0 0 0-2 2v11a2 2 0 0 0 2 2h11a2 2 0 0 0 2-2v-4'/>"
            }
            "share" => {
                "<path d='M12 14V3m-4 4 4-4 4 4M8 10H6a2 2 0 0 0-2 2v7a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-7a2 2 0 0 0-2-2h-2'/>"
            }
            "star" | "star-filled" => {
                "<path d='m12 3 2.8 5.7 6.3.9-4.6 4.5 1.1 6.3-5.6-3-5.6 3 1.1-6.3L3 9.6l6.2-.9z'/>"
            }
            "shuffle" => {
                "<path d='M3 6h3c5 0 7 12 12 12h3m-4-4l4 4-4 4M3 18h3c5 0 7-12 12-12h3m-4-4l4 4-4 4'/>"
            }
            "expand" => "<path d='M4 9V4h5m6 0h5v5M4 15v5h5m6 0h5v-5'/>",
            "hide" => "<path d='M4 18h16M8 8l4 4 4-4'/>",
            "more" => {
                "<circle cx='5' cy='12' r='1'/><circle cx='12' cy='12' r='1'/><circle cx='19' cy='12' r='1'/>"
            }
            "plus" => "<path d='M12 5v14M5 12h14'/>",
            "sort-up" => "<path d='M7 20V5M4 8l3-3 3 3M13 6h4m-4 5h6m-6 5h8'/>",
            "sort-down" => "<path d='M7 4v15m-3-3 3 3 3-3M13 6h8m-8 5h6m-6 5h4'/>",
            "trash" => "<path d='M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13M10 10v7m4-7v7'/>",
            "refresh" => {
                "<path d='M20 7v5h-5M4 17v-5h5M5.5 7a7.5 7.5 0 0112.4-2L20 8M4 16l2.1 3a7.5 7.5 0 0012.4-2'/>"
            }
            "restore" => "<path d='M4 4v6h6M5 9a8 8 0 111 10M12 8v5l3 2'/>",
            "chevron" => "<path d='M9 5l7 7-7 7'/>",
            "back" => "<path d='M15 5l-7 7 7 7'/>",
            "edit" => "<path d='M15 4l5 5M4 20l5-1L20 8a3.5 3.5 0 00-5-5L4 14z'/>",
            "close" => "<path d='M6 6l12 12M18 6L6 18'/>",
            "volume" => "<path d='M4 9h4l5-4v14l-5-4H4zM17 8a6 6 0 010 8'/>",
            _ => "<circle cx='12' cy='12' r='8'/><circle cx='12' cy='12' r='2'/>",
        };
        Ok(Some(format!("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='{fill}' stroke='white' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'>{path}</svg>").into_bytes().into()))
    }
    fn list(&self, _: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}
fn icon(name: &'static str, color: u32) -> Svg {
    // GPUI 0.2.2's SVG painter requires an explicit color on this element;
    // inherited text color alone does not produce a drawable sprite.
    svg().path(name).size(px(20.)).text_color(rgb(color))
}

fn toggle_icon(name: &'static str, color: u32, active: bool) -> Svg {
    let glyph = match (name, active) {
        ("heart", true) => "heart-filled",
        ("star", true) => "star-filled",
        _ => name,
    };
    icon(glyph, color)
}

impl RadioApp {
    fn button(
        &self,
        label: impl Into<String>,
        action: Action,
        active: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let label = label.into();
        let symbol = match &action {
            Action::NewPlaylist
            | Action::AddChannel
            | Action::FillPlaylist
            | Action::AddTrack(_) => Some("plus"),
            Action::Index(_) | Action::IndexFull(_) => Some("refresh"),
            Action::RemoveChannel(_)
            | Action::RemoveVideo(_)
            | Action::DeletePlaylist(_)
            | Action::ClearKey => Some("trash"),
            Action::Item(_, _, operation) if operation == "remove" => Some("trash"),
            _ => None,
        };
        if let Some(symbol) = symbol {
            return self.icon_button(symbol, &label, action, active, cx);
        }
        let keyboard = action.clone();
        let p = self.palette;
        div()
            .id(SharedString::from(format!("button-{action:?}")))
            .min_h(px(38.))
            .px_3()
            .py_2()
            .rounded_lg()
            .flex()
            .items_center()
            .justify_center()
            .gap_2()
            .bg(rgb(if active { p.soft } else { p.raised }))
            .text_color(rgb(if active { p.accent } else { p.text }))
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .when(matches!(action, Action::CycleChannelSort), |button| {
                let arrow = if matches!(
                    self.settings.channel_video_sort,
                    ChannelVideoSort::Name | ChannelVideoSort::Oldest
                ) {
                    "sort-up"
                } else {
                    "sort-down"
                };
                button
                    .min_w(px(140.))
                    .child(icon(arrow, p.accent).size(px(17.)))
            })
            .cursor_pointer()
            .focusable()
            .tab_index(0)
            .hover(move |style| style.bg(rgb(p.soft)))
            .focus(move |style| style.bg(rgb(p.line)).text_color(rgb(p.text)))
            .on_click(cx.listener(move |this, _, window, cx| this.act(action.clone(), window, cx)))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    this.act(keyboard.clone(), window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(label)
            .into_any_element()
    }

    fn action_row(
        &self,
        label: &str,
        symbol: &'static str,
        action: Action,
        active: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let p = self.palette;
        let color = if symbol == "trash" {
            if p.bg == Palette::light().bg {
                0xb42346
            } else {
                0xef8497
            }
        } else if active {
            p.accent
        } else {
            p.text
        };
        let keyboard = action.clone();
        div()
            .id(SharedString::from(format!("action-row-{action:?}")))
            .w_full()
            .min_h(px(46.))
            .px_3()
            .py_2()
            .rounded_lg()
            .bg(rgb(if active { p.soft } else { p.raised }))
            .flex()
            .items_center()
            .gap_3()
            .cursor_pointer()
            .focusable()
            .tab_index(0)
            .hover(move |style| style.bg(rgb(p.soft)))
            .focus(move |style| style.bg(rgb(p.line)))
            .on_click(cx.listener(move |this, _, window, cx| this.act(action.clone(), window, cx)))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    this.act(keyboard.clone(), window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(toggle_icon(symbol, color, active).flex_shrink_0())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(rgb(color))
                    .text_size(px(12.))
                    .child(label.to_owned()),
            )
            .into_any_element()
    }

    fn icon_button(
        &self,
        name: &'static str,
        label: &str,
        action: Action,
        active: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let p = self.palette;
        let color = if name == "trash" {
            if p.bg == Palette::light().bg {
                0xb42346
            } else {
                0xef8497
            }
        } else if active {
            p.accent
        } else {
            p.muted
        };
        let keyboard = action.clone();
        let hint = label.to_owned();
        div()
            .id(SharedString::from(format!("icon-{action:?}")))
            .size(px(40.))
            .flex_shrink_0()
            .rounded_lg()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(if active { p.soft } else { p.panel }))
            .group_hover("browse-row", move |style| style.bg(rgb(p.raised)))
            .cursor_pointer()
            .focusable()
            .tab_index(0)
            .hover(move |style| style.bg(rgb(p.soft)))
            .focus(move |style| style.bg(rgb(p.line)))
            .tooltip(move |_, cx| cx.new(|_| Hint(hint.clone())).into())
            .on_click(cx.listener(move |this, _, window, cx| {
                this.act(action.clone(), window, cx);
                cx.stop_propagation();
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    this.act(keyboard.clone(), window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(toggle_icon(name, color, active))
            .into_any_element()
    }
    fn navigation(&self, bottom: bool, cx: &Context<Self>) -> AnyElement {
        let p = self.palette;
        let mut nav = div().flex().gap_1();
        nav = if bottom {
            nav.h(px(70.))
                .flex_shrink_0()
                .px_3()
                .py_2()
                .border_t_1()
                .border_color(rgb(p.line))
                .bg(rgb(p.panel))
        } else {
            nav.flex_col().py_3()
        };
        for (page, name, label) in [
            (Page::Player, "radio", "Player"),
            (Page::Library, "library", "Bibliothek"),
            (Page::Playlists, "playlist", "Playlists"),
            (Page::Settings, "settings", "Optionen"),
        ] {
            let active = self.page == page;
            let mut button =
                div()
                    .id(SharedString::from(format!("nav-{page:?}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_3()
                    .rounded_lg()
                    .cursor_pointer()
                    .bg(rgb(if active { p.soft } else { p.panel }))
                    .text_color(rgb(if active { p.accent } else { p.muted }))
                    .focusable()
                    .tab_index(0)
                    .focus(move |style| style.bg(rgb(p.line)).text_color(rgb(p.text)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.act(Action::Page(page), window, cx)
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key == "enter" {
                            this.act(Action::Page(page), window, cx);
                        }
                    }));
            button = if bottom {
                button
                    .flex_1()
                    .min_w_0()
                    .flex_col()
                    .justify_center()
                    .py_1()
                    .text_size(px(10.))
            } else {
                button.text_size(px(12.))
            };
            nav = nav.child(
                button
                    .child(icon(name, if active { p.accent } else { p.muted }))
                    .child(label),
            );
        }
        nav.into_any_element()
    }
    fn section_title(&self, title: &str, subtitle: Option<String>) -> AnyElement {
        let p = self.palette;
        let mut head = div().flex().flex_col().gap_1().mb_4().child(
            div()
                .text_size(px(25.))
                .font_weight(FontWeight::BOLD)
                .child(title.to_owned()),
        );
        if let Some(subtitle) = subtitle {
            head = head.child(
                div()
                    .text_color(rgb(p.muted))
                    .text_size(px(12.))
                    .child(subtitle),
            );
        }
        head.into_any_element()
    }
    fn empty(&self, title: &str) -> AnyElement {
        let p = self.palette;
        div()
            .py_10()
            .px_4()
            .rounded_xl()
            .bg(rgb(p.panel))
            .flex()
            .flex_col()
            .gap_3()
            .items_center()
            .text_color(rgb(p.muted))
            .child(icon("radio", p.muted).size(px(36.)))
            .child(title.to_owned())
            .into_any_element()
    }
    fn content_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        match self.page {
            Page::Player => self.queue_view(cx),
            Page::Library => self.library_view(cx),
            Page::Playlists => self.playlists_view(cx),
            Page::Settings => self.settings_view(cx),
        }
    }
    fn channel_favorite_button(&self, channel: &Channel, cx: &Context<Self>) -> AnyElement {
        self.icon_button(
            "star",
            if channel.favorite {
                "Kanal aus Favoriten nehmen"
            } else {
                "Kanal als Favorit markieren"
            },
            Action::FavoriteChannel(channel.id.clone()),
            channel.favorite,
            cx,
        )
    }

    fn clickable_row(&self, action: Action, active: bool, cx: &Context<Self>) -> Stateful<Div> {
        let p = self.palette;
        let keyboard = action.clone();
        div()
            .id(SharedString::from(format!("row-{action:?}")))
            .group("browse-row")
            .w_full()
            .mb_2()
            .rounded_xl()
            .bg(rgb(if active { p.soft } else { p.panel }))
            .cursor_pointer()
            .focusable()
            .tab_index(0)
            .hover(move |style| style.bg(rgb(p.raised)))
            .focus(move |style| style.bg(rgb(p.soft)))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.act(action.clone(), window, cx);
                cx.stop_propagation();
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    this.act(keyboard.clone(), window, cx);
                    cx.stop_propagation();
                }
            }))
    }

    fn channel_row(&self, channel: &Channel, management: bool, cx: &Context<Self>) -> AnyElement {
        let p = self.palette;
        let action = if management {
            Action::ManageChannel(channel.id.clone())
        } else {
            Action::Channel(channel.id.clone())
        };
        self.clickable_row(action, false, cx)
            .px_3()
            .py_2()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h(px(54.))
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .size(px(42.))
                            .flex_shrink_0()
                            .rounded_lg()
                            .bg(rgb(p.soft))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon("library", p.accent)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(channel.name.clone()),
                            )
                            .child(
                                div()
                                    .mt_1()
                                    .text_size(px(11.))
                                    .text_color(rgb(p.muted))
                                    .child(format!("{} Titel", channel.video_count)),
                            ),
                    ),
            )
            .child(self.channel_favorite_button(channel, cx))
            .when(management, |row| {
                row.child(self.icon_button(
                    "refresh",
                    "Kanal indexieren",
                    Action::Index(Some(channel.id.clone())),
                    false,
                    cx,
                ))
                .child(self.icon_button(
                    "trash",
                    "Kanal entfernen",
                    Action::RemoveChannel(channel.id.clone()),
                    false,
                    cx,
                ))
            })
            .when(!management, |row| {
                row.child(self.icon_button(
                    "more",
                    "Kanal verwalten",
                    Action::ManageChannel(channel.id.clone()),
                    false,
                    cx,
                ))
            })
            .into_any_element()
    }

    fn queue_view(&self, cx: &Context<Self>) -> AnyElement {
        let p = self.palette;
        // The spinning record repaints independently of queue changes. Keep one
        // resolved snapshot and build row elements only for the visible range.
        let tracks = self.upcoming.get_or_init(|| {
            domain::upcoming_tracks(
                self.queue_videos(),
                self.current.as_ref().map(|v| v.id.as_str()),
            )
            .into()
        });
        let panel = div()
            .flex()
            .flex_col()
            .min_w_0()
            .overflow_hidden()
            .px_5()
            .pb_2()
            .when(self.effective_compact, |panel| {
                panel.flex_1().min_h(px(80.))
            })
            .when(!self.effective_compact, |panel| panel.size_full().pt_5())
            .child(
                div()
                    .flex_shrink_0()
                    .pb_2()
                    .text_size(px(if self.effective_compact { 15. } else { 25. }))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Warteschlange"),
            );
        if tracks.is_empty() {
            return panel
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(p.muted))
                        .child("Keine weiteren Titel"),
                )
                .into_any_element();
        }
        let tracks = Rc::clone(tracks);
        panel
            .child(
                uniform_list(
                    ("player-queue", self.load_generation),
                    tracks.len(),
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        range
                            .map(|index| this.queue_row(&tracks[index], cx))
                            .collect()
                    }),
                )
                .flex_1()
                .min_h_0()
                .w_full(),
            )
            .into_any_element()
    }

    fn queue_row(&self, video: &Video, cx: &Context<Self>) -> AnyElement {
        let p = self.palette;
        let duration = if video.live_status == "live" {
            Some("LIVE".into())
        } else {
            (video.duration > 0).then(|| time(video.duration as f64))
        };
        let row = self
            .clickable_row(Action::Queue(video.id.clone()), false, cx)
            .mb_0()
            .h_full()
            .px_3()
            .flex()
            .items_center()
            .gap_3()
            .bg(rgb(p.raised))
            .hover(move |style| style.bg(rgb(p.soft)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(13.))
                    .line_clamp(2)
                    .child(video.title.clone()),
            )
            .when_some(duration, |row, label| {
                row.child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(11.))
                        .text_color(rgb(p.muted))
                        .child(label),
                )
            });
        div().h(px(52.)).pb_1().child(row).into_any_element()
    }

    fn playback_matches_current(&self) -> bool {
        self.current.as_ref().is_some_and(|video| {
            video.id == self.playback.video_id && self.playback.generation == self.load_generation
        })
    }

    fn is_live(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|video| video.live_status == "live")
            || self.playback_matches_current() && self.playback.is_live
    }

    fn can_seek(&self) -> bool {
        !self.quitting
            && self.playback_matches_current()
            && !self.is_live()
            && self
                .current
                .as_ref()
                .is_none_or(|video| video.live_status != "upcoming")
            && self.playback.seekable
            && self.playback.duration.is_finite()
            && self.playback.duration > 0.
            && matches!(
                self.playback.state,
                PlaybackState::Playing | PlaybackState::Paused
            )
    }

    fn vinyl_can_animate(&self) -> bool {
        !self.quitting
            && self.desktop.borrow().visible()
            && self.desktop.borrow().animations_enabled()
            && self.dialog.is_none()
            && self.notice.is_none()
            && (!self.effective_compact || self.page == Page::Player)
            && !self.video_visible()
            && self.playback_matches_current()
            && self.playback.state == PlaybackState::Playing
    }

    fn video_visible(&self) -> bool {
        self.settings.video_visible
            && !self.quitting
            && self.dialog.is_none()
            && self.notice.is_none()
            && (!self.effective_compact || self.page == Page::Player)
            && self.playback_matches_current()
            && self.playback.has_video
            && matches!(
                self.playback.state,
                PlaybackState::Playing | PlaybackState::Paused
            )
    }

    fn player_view(&self, cx: &Context<Self>) -> AnyElement {
        let p = self.palette;
        let title = self
            .current
            .as_ref()
            .map(|v| v.title.clone())
            .unwrap_or_else(|| "Kein Titel ausgewählt".into());
        let channel = self
            .current
            .as_ref()
            .map(|v| channel_name(&self.library, v))
            .unwrap_or_default();
        let desktop = self.desktop.clone();
        let show = self.video_visible();
        let show_seek =
            self.stage_hovered && self.can_seek() && self.dialog.is_none() && self.notice.is_none();
        let status = match self.playback.state {
            PlaybackState::Loading => Some("Verbindet …"),
            PlaybackState::Error => Some("Nicht verfügbar"),
            _ => None,
        };
        let mut stage = div()
            .relative()
            .h(px(200.))
            .w_full()
            .flex_shrink_0()
            .rounded_xl()
            .overflow_hidden()
            .bg(linear_gradient(
                145.,
                linear_color_stop(rgb(0x51466a), 0.),
                linear_color_stop(rgb(0x2c2f47), 1.),
            ))
            .flex()
            .items_center()
            .justify_center();
        if !show {
            let motion = self.vinyl_motion.clone();
            let animation_allowed = self.vinyl_can_animate();
            stage = stage.child(
                canvas(
                    |bounds, window, _| bounds.intersects(&window.content_mask().bounds),
                    move |bounds, visible, window, cx| {
                        let mut clock = motion.borrow_mut();
                        clock.set_running(animation_allowed && visible);
                        if visible {
                            paint_vinyl(bounds, clock.angle(), window, cx);
                            if clock.started.is_some() && !clock.frame_pending {
                                // The disc takes 25 seconds per turn. Schedule at most
                                // 24 animation frames/s, independently of monitor refresh.
                                clock.frame_pending = true;
                                let view = window.current_view();
                                let motion = motion.clone();
                                let timer =
                                    cx.background_executor().timer(Duration::from_millis(42));
                                cx.spawn(async move |cx| {
                                    timer.await;
                                    let mut clock = motion.borrow_mut();
                                    clock.frame_pending = false;
                                    let running = clock.started.is_some();
                                    drop(clock);
                                    if running {
                                        let _ = cx.update(|cx| cx.notify(view));
                                    }
                                })
                                .detach();
                            }
                        }
                    },
                )
                .size_full(),
            );
        }
        stage = stage.child(
            canvas(
                move |bounds, window, _| {
                    let clip = window.content_mask().bounds;
                    let _ = desktop.borrow_mut().set_stage_bounds(
                        [
                            f32::from(bounds.origin.x),
                            f32::from(bounds.origin.y),
                            f32::from(bounds.size.width),
                            f32::from(bounds.size.height),
                        ],
                        [
                            f32::from(clip.origin.x),
                            f32::from(clip.origin.y),
                            f32::from(clip.size.width),
                            f32::from(clip.size.height),
                        ],
                        show,
                        show_seek,
                    );
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        );
        if show_seek {
            let mut controls = div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_between();
            for (symbol, seconds) in [("seek-back", -15), ("seek-forward", 15)] {
                let button = div()
                    .id(symbol)
                    .size(px(SEEK_BUTTON_SIZE))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(rgb(0x282333))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .focusable()
                    .tab_index(0)
                    .hover(|style| style.bg(rgb(0x544767)))
                    .focus(|style| style.bg(rgb(0x4c405e)))
                    .active(|style| style.bg(rgb(0x66547e)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.act(Action::SeekBy(seconds), window, cx)
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            this.act(Action::SeekBy(seconds), window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(icon(symbol, 0xf4efff).size(px(35.)));
                controls = controls.child(
                    div()
                        .w(relative(SEEK_SIDE_FRACTION))
                        .min_w(px(SEEK_BUTTON_SIZE))
                        .flex()
                        .justify_center()
                        .child(button),
                );
            }
            stage = stage.child(controls);
        }
        let details = div()
            .id("player-scroll")
            .when(self.effective_compact, |details| {
                details.max_h(relative(0.6))
            })
            .when(!self.effective_compact, |details| details.flex_1())
            .min_h_0()
            .overflow_y_scroll()
            .px_5()
            .py_4()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(p.muted))
                            .child("JETZT LÄUFT"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .when_some(self.current.as_ref(), |links, video| {
                                links.child(self.icon_button(
                                    "share",
                                    "Auf YouTube öffnen",
                                    Action::OpenYoutube(video.id.clone()),
                                    false,
                                    cx,
                                ))
                            })
                            .child(self.icon_button(
                                "video",
                                "Video ein-/ausblenden",
                                Action::VideoToggle,
                                self.settings.video_visible,
                                cx,
                            )),
                    ),
            )
            .child(stage)
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(21.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .line_clamp(3)
                                    .child(title),
                            )
                            .when(!channel.is_empty(), |info| {
                                info.child(
                                    div()
                                        .mt_2()
                                        .text_size(px(12.))
                                        .text_color(rgb(p.muted))
                                        .truncate()
                                        .child(channel),
                                )
                            }),
                    )
                    .child(self.icon_button(
                        "heart",
                        "Favorit",
                        Action::Favorite,
                        self.current.as_ref().is_some_and(|v| v.favorite),
                        cx,
                    )),
            )
            .when_some(status, |scroll, status| {
                scroll.child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(p.accent))
                        .child(status),
                )
            });
        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(rgb(p.panel))
            .child(details)
            .when(self.effective_compact, |player| {
                player.child(self.queue_view(cx))
            })
            .child(self.controls(cx))
            .into_any_element()
    }
    fn slider(&self, volume: bool, cx: &Context<Self>) -> AnyElement {
        let p = self.palette;
        // Live streams expose no seek target, even when a DVR buffer reports a
        // duration. This branch has no focus, keyboard or pointer handlers.
        if !volume && !self.can_seek() {
            return div()
                .id("seek-disabled")
                .w_full()
                .h(px(24.))
                .flex()
                .items_center()
                .child(div().w_full().h(px(4.)).rounded_full().bg(rgb(p.line)))
                .into_any_element();
        }
        let value = if volume {
            self.settings.volume as f32 / 100.
        } else if self.playback.duration > 0. {
            (self.playback.position / self.playback.duration).clamp(0., 1.) as f32
        } else {
            0.
        };
        let entity = cx.entity().downgrade();
        div()
            .id(if volume {
                "volume-slider"
            } else {
                "seek-slider"
            })
            // The volume slider participates directly in its horizontal row.
            // A percentage-sized child inside an auto-width flex wrapper can
            // otherwise resolve to zero width during Taffy's intrinsic pass.
            .when(volume, |slider| slider.flex_1().min_w_0())
            .when(!volume, |slider| slider.w_full())
            .h(px(24.))
            .relative()
            .cursor_pointer()
            .flex()
            .items_center()
            .focusable()
            .tab_index(0)
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if this.quitting || !volume && !this.can_seek() {
                    return;
                }
                let delta = match event.keystroke.key.as_str() {
                    "left" | "down" => -5.,
                    "right" | "up" => 5.,
                    _ => return,
                };
                if volume {
                    this.settings.volume =
                        (this.settings.volume as f64 + delta).clamp(0., 100.) as u8;
                    let _ = this.player.set_volume(this.settings.volume);
                    this.save_settings();
                } else {
                    let _ = this.player.seek_by(this.load_generation, delta);
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    if this.quitting || !volume && !this.can_seek() {
                        return;
                    }
                    if volume {
                        this.dragging_volume = true;
                    } else {
                        this.dragging_seek = true;
                    }
                    this.adjust_slider(volume, event.position.x);
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                if (volume && this.dragging_volume) || (!volume && this.dragging_seek) {
                    this.adjust_slider(volume, event.position.x);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.dragging_volume = false;
                    this.dragging_seek = false;
                    if volume {
                        this.save_settings();
                    }
                    cx.notify();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.dragging_volume = false;
                    this.dragging_seek = false;
                    if volume {
                        this.save_settings();
                    }
                    cx.notify();
                }),
            )
            .child(
                div()
                    .w_full()
                    .h(px(4.))
                    .rounded_full()
                    .bg(rgb(p.line))
                    .child(
                        div()
                            .w(relative(value))
                            .h_full()
                            .rounded_full()
                            .bg(rgb(p.accent)),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .left(relative(value))
                    .ml(px(-4.))
                    .size(px(9.))
                    .rounded_full()
                    .bg(rgb(p.accent)),
            )
            .child(
                canvas(
                    move |bounds, _, cx| {
                        let _ = entity.update(cx, |this, _| {
                            if volume {
                                this.volume_bounds = bounds
                            } else {
                                this.seek_bounds = bounds
                            }
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .into_any_element()
    }
    fn adjust_slider(&mut self, volume: bool, x: Pixels) {
        if self.quitting || !volume && !self.can_seek() {
            return;
        }
        let bounds = if volume {
            self.volume_bounds
        } else {
            self.seek_bounds
        };
        let ratio =
            (f32::from(x - bounds.left()) / f32::from(bounds.size.width).max(1.)).clamp(0., 1.);
        if volume {
            self.settings.volume = (ratio * 100.).round() as u8;
            let _ = self.player.set_volume(self.settings.volume);
        } else {
            let _ = self.player.seek(self.playback.duration * ratio as f64);
        }
    }
    fn controls(&self, cx: &Context<Self>) -> AnyElement {
        let p = self.palette;
        let live = self.is_live();
        let playing = self.playback.state == PlaybackState::Playing;
        div()
            .flex_shrink_0()
            .px_5()
            .pt_2()
            .pb_3()
            .bg(rgb(p.panel))
            .border_t_1()
            .border_color(rgb(p.line))
            .flex()
            .flex_col()
            .child(self.slider(false, cx))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_size(px(10.))
                    .text_color(rgb(p.muted))
                    .child(if live {
                        String::new()
                    } else {
                        time(self.playback.position)
                    })
                    .child(if live {
                        "LIVE".into()
                    } else {
                        time(self.playback.duration)
                    }),
            )
            .child(
                div()
                    .h(px(68.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(self.icon_button(
                        "shuffle",
                        "Zufall",
                        Action::Shuffle,
                        self.settings.shuffle,
                        cx,
                    ))
                    .child(self.icon_button("previous", "Zurück", Action::Previous, false, cx))
                    .child(
                        div()
                            .id("main-play")
                            .size(px(60.))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(rgb(0xb7a3ff))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .focusable()
                            .tab_index(0)
                            .hover(|style| style.bg(rgb(0xc7b7ff)))
                            .focus(|style| style.bg(rgb(0xdacfff)))
                            .tooltip(|_, cx| cx.new(|_| Hint("Wiedergabe / Pause".into())).into())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.act(Action::Toggle, window, cx);
                            }))
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                                if event.keystroke.key == "enter" || event.keystroke.key == "space"
                                {
                                    this.act(Action::Toggle, window, cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .child(
                                icon(if playing { "pause" } else { "play" }, 0x191322)
                                    .size(px(26.)),
                            ),
                    )
                    .child(self.icon_button("next", "Weiter", Action::Next, false, cx))
                    .child(if let Some(video) = &self.current {
                        self.icon_button(
                            "more",
                            "Titel verwalten",
                            Action::EditVideo(video.id.clone()),
                            false,
                            cx,
                        )
                    } else {
                        // Preserve the transport geometry without offering a
                        // second, misleading shortcut to the video-link form.
                        div().size(px(40.)).flex_shrink_0().into_any_element()
                    }),
            )
            .child(
                div()
                    .flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap_3()
                    .text_color(rgb(p.muted))
                    .child(icon("volume", p.muted).size(px(16.)).flex_shrink_0())
                    .child(self.slider(true, cx))
                    .child(
                        div()
                            .w(px(32.))
                            .flex_shrink_0()
                            .text_size(px(10.))
                            .child(format!("{}%", self.settings.volume)),
                    ),
            )
            .into_any_element()
    }
    fn mini_player(&self, _window: &Window, cx: &Context<Self>) -> AnyElement {
        let p = self.palette;
        let video = self.current.as_ref().unwrap();
        let channel = channel_name(&self.library, video);
        // A single shaped line travels only when it actually exceeds its clip.
        let elapsed = self.title_started.elapsed().as_secs_f32();
        let title_for_canvas = video.title.clone();
        let color = rgb(p.text);
        let overflow_state = self.marquee_overflow.clone();
        let reduced = !self.desktop.borrow().animations_enabled();
        div()
            .h(px(64.))
            .flex_shrink_0()
            .mx_3()
            .mb_2()
            .px_3()
            .py_2()
            .rounded_xl()
            .bg(rgb(p.raised))
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .size(px(34.))
                    .rounded_lg()
                    .bg(rgb(p.soft))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(p.accent))
                    .child(icon("radio", p.accent)),
            )
            .child(
                div()
                    .id("mini-title-open")
                    .flex_1()
                    .min_w_0()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.act(Action::Page(Page::Player), window, cx)
                    }))
                    .child(
                        div().h(px(20.)).w_full().overflow_hidden().child(
                            canvas(
                                |bounds, _, _| bounds,
                                move |bounds, _, window, cx| {
                                    let text: SharedString = title_for_canvas.into();
                                    let run = TextRun {
                                        len: text.len(),
                                        font: font("Segoe UI"),
                                        color: color.into(),
                                        background_color: None,
                                        underline: None,
                                        strikethrough: None,
                                    };
                                    let line = window.text_system().shape_line(
                                        text,
                                        px(12.),
                                        &[run],
                                        None,
                                    );
                                    let overflow = (f32::from(line.width)
                                        - f32::from(bounds.size.width))
                                    .max(0.);
                                    overflow_state.set(overflow > 0.);
                                    let travel = (overflow / 28.).max(2.2);
                                    let cycle = 2. * (1.5 + travel);
                                    let phase = elapsed % cycle;
                                    let offset = if overflow <= 0. || reduced {
                                        0.
                                    } else if phase < 1.5 {
                                        0.
                                    } else if phase < 1.5 + travel {
                                        overflow * (phase - 1.5) / travel
                                    } else if phase < 3. + travel {
                                        overflow
                                    } else {
                                        overflow * (1. - (phase - 3. - travel) / travel)
                                    };
                                    let _ = line.paint(
                                        point(bounds.left() - px(offset), bounds.top()),
                                        px(20.),
                                        window,
                                        cx,
                                    );
                                },
                            )
                            .size_full(),
                        ),
                    )
                    .when(!channel.is_empty(), |info| {
                        info.child(
                            div()
                                .truncate()
                                .text_size(px(10.))
                                .text_color(rgb(p.muted))
                                .child(channel),
                        )
                    }),
            )
            .child(self.icon_button(
                if self.playback.state == PlaybackState::Playing {
                    "pause"
                } else {
                    "play"
                },
                "Wiedergabe / Pause",
                Action::Toggle,
                false,
                cx,
            ))
            .child(self.icon_button("next", "Weiter", Action::Next, false, cx))
            .into_any_element()
    }
}

impl RadioApp {
    fn browse_rows(&mut self, cx: &App) -> Rc<[LibraryItem]> {
        let filter = LibraryFilter {
            view: self.navigation.current.clone(),
            search: self.search_input.read(cx).value().trim().to_lowercase(),
            sort: self.settings.channel_video_sort,
            show_hidden: self.show_hidden,
        };
        if let Some(previous) = &self.library_results
            && !previous.stale
            && previous.filter == filter
        {
            return previous.rows.clone();
        }

        let rows: Rc<[LibraryItem]> = match &self.navigation.current {
            LibraryView::Channels => domain::library_channels(&self.library, &filter.search)
                .into_iter()
                .map(LibraryItem::Channel)
                .collect(),
            LibraryView::Radio => self
                .radios(cx)
                .into_iter()
                .map(LibraryItem::Video)
                .collect(),
            LibraryView::Singles => domain::select_videos(&self.library, &self.selection(cx))
                .into_iter()
                .map(LibraryItem::Video)
                .collect(),
            LibraryView::Channel(_) => self
                .selected(cx)
                .into_iter()
                .map(LibraryItem::Video)
                .collect(),
        };
        // Keep the same visible item during background indexing. A new search,
        // tab or sort starts at the top and invalidates cached row heights.
        let offset = self.library_scroll.logical_scroll_top();
        let saved = self
            .library_results
            .is_none()
            .then(|| self.navigation.mark())
            .flatten();
        let anchor = self
            .library_results
            .as_ref()
            .filter(|old| {
                old.filter == filter && (offset.item_ix > 0 || offset.offset_in_item > px(0.))
            })
            .and_then(|old| old.rows.get(offset.item_ix))
            .map(|row| (row.id(), offset.item_ix, offset.offset_in_item))
            .or_else(|| {
                let mark = saved?;
                Some((mark.top_id.as_deref()?, mark.index, px(mark.inset.max(0.))))
            });
        self.library_scroll.reset(rows.len());
        if let Some((id, previous_index, inset)) = anchor
            && !rows.is_empty()
        {
            let index = rows
                .iter()
                .position(|row| row.id() == id)
                .unwrap_or_else(|| previous_index.min(rows.len() - 1));
            self.library_scroll.scroll_to(ListOffset {
                item_ix: index,
                offset_in_item: inset,
            });
        }
        self.library_results = Some(LibraryResults {
            filter,
            rows: rows.clone(),
            stale: false,
        });
        rows
    }

    fn library_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let rows = self.browse_rows(cx);
        let mut tabs = div().flex().gap_2().mb_4();
        for (tab, label) in [
            (LibraryView::Channels, "Kanäle"),
            (LibraryView::Singles, "Einzelvideos"),
            (LibraryView::Radio, "Radio"),
        ] {
            let active = self.navigation.current == tab
                || tab == LibraryView::Channels && self.navigation.current.channel().is_some();
            tabs = tabs.child(self.button(label, Action::Tab(tab), active, cx));
        }
        let (add_label, add_action) = if self.navigation.current == LibraryView::Singles {
            ("Video per Link hinzufügen", Action::AddVideo)
        } else {
            ("Kanal hinzufügen", Action::AddChannel)
        };
        let mut header = div()
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(self.section_title("Bibliothek", None))
                    .child(self.icon_button("plus", add_label, add_action, false, cx)),
            )
            .child(tabs);
        if let Some(id) = &self.add_to_playlist {
            let name = self
                .library
                .playlists
                .iter()
                .find(|playlist| &playlist.id == id)
                .map(|playlist| playlist.name.clone())
                .unwrap_or_default();
            header = header.child(
                div()
                    .mb_4()
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .bg(rgb(p.soft))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .truncate()
                            .child(format!("Hinzufügen zu {name}")),
                    )
                    .child(self.button("Fertig", Action::Playlist(id.clone()), true, cx)),
            );
        }
        let channel = self.navigation.current.channel().and_then(|id| {
            self.library
                .channels
                .iter()
                .find(|channel| channel.id == id)
        });
        if let Some(channel) = channel {
            header = header.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .mb_3()
                    .child(self.icon_button(
                        "back",
                        "Alle Kanäle",
                        Action::Tab(LibraryView::Channels),
                        false,
                        cx,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_clamp(2)
                            .child(channel.name.clone()),
                    )
                    .child(self.channel_favorite_button(channel, cx))
                    .child(self.icon_button(
                        "refresh",
                        "Kanal indexieren",
                        Action::Index(Some(channel.id.clone())),
                        false,
                        cx,
                    ))
                    .child(self.icon_button(
                        "more",
                        "Kanal verwalten",
                        Action::ManageChannel(channel.id.clone()),
                        false,
                        cx,
                    )),
            );
        }
        header = header.child(div().mb_2().child(self.search_input.clone()));
        if self.navigation.current != LibraryView::Channels {
            let radio = self.navigation.current == LibraryView::Radio;
            let count = format!("{} {}", rows.len(), if radio { "Sender" } else { "Titel" });
            let mut toolbar = div()
                .flex()
                .flex_wrap()
                .gap_2()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(p.muted))
                        .child(count),
                );
            if channel.is_some() {
                let label = match self.settings.channel_video_sort {
                    ChannelVideoSort::Name => "A–Z",
                    ChannelVideoSort::NameDescending => "Z–A",
                    ChannelVideoSort::Newest => "Neueste zuerst",
                    ChannelVideoSort::Oldest => "Älteste zuerst",
                };
                toolbar = toolbar.child(self.button(label, Action::CycleChannelSort, true, cx));
            }
            header = header.child(toolbar.mb_2().child(self.button(
                "Entfernte anzeigen",
                Action::Hidden,
                self.show_hidden,
                cx,
            )));
        }
        let mut content = div()
            .id("library")
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .p_5()
            .when(!rows.is_empty(), |view| {
                view.on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
                    let list = &this.library_scroll;
                    // The list handles its own viewport. Its fixed header and
                    // padding belong to the same pane but lie outside it.
                    if list.viewport_bounds().contains(&event.position) {
                        return;
                    }
                    let current = -list.scroll_px_offset_for_scrollbar().y;
                    let delta = event.delta.pixel_delta(px(20.)).y;
                    let target =
                        (current - delta).clamp(px(0.), list.max_offset_for_scrollbar().height);
                    if target != current {
                        list.scroll_by(target - current);
                        cx.notify();
                    }
                }))
            })
            .child(header);
        if rows.is_empty() {
            let message = if !self.search_input.read(cx).value().trim().is_empty() {
                "Keine Treffer"
            } else {
                match &self.navigation.current {
                    LibraryView::Channels => "Noch keine Titel indexiert",
                    LibraryView::Singles => "Über + ein Video per Link hinzufügen",
                    LibraryView::Radio => "Keine laufenden Streams indexiert",
                    LibraryView::Channel(_) => "Keine Titel",
                }
            };
            content = content.child(self.empty(message));
        } else {
            let items = list(
                self.library_scroll.clone(),
                cx.processor(move |this, index: usize, _, cx| {
                    let item = match &rows[index] {
                        LibraryItem::Channel(channel) => this.channel_row(channel, false, cx),
                        LibraryItem::Video(video) => this.track(video, None, cx),
                    };
                    div().w_full().child(item).into_any_element()
                }),
            )
            .flex_1()
            .min_h_0()
            .w_full();
            content = content.child(items);
        }
        content.into_any_element()
    }
    fn track(&self, video: &Video, playlist: Option<&str>, cx: &Context<Self>) -> AnyElement {
        let p = self.palette;
        let current = self.current.as_ref().is_some_and(|v| v.id == video.id);
        let id = video.id.clone();
        let library_row = self.page == Page::Library;
        let radio = library_row && self.navigation.current == LibraryView::Radio;
        let (glyph, label, play) = if library_row && (video.removed || video.blocked) {
            (
                "restore",
                "Wiederherstellen",
                Action::RestoreVideo(id.clone()),
            )
        } else if radio
            && current
            && self.playback_matches_current()
            && matches!(
                self.playback.state,
                PlaybackState::Playing | PlaybackState::Paused
            )
        {
            if self.playback.state == PlaybackState::Playing {
                ("pause", "Sender pausieren", Action::Toggle)
            } else {
                ("play", "Sender fortsetzen", Action::Toggle)
            }
        } else if radio {
            ("play", "Sender abspielen", Action::Radio(id.clone()))
        } else {
            ("play", "Abspielen", Action::Play(id.clone()))
        };
        let mut details = Vec::new();
        let channel = channel_name(&self.library, video);
        if !channel.is_empty() {
            details.push(channel);
        }
        if video.live_status == "live" {
            details.push("LIVE".into());
        } else if video.live_status == "upcoming" {
            details.push("Geplant".into());
        } else if video.duration > 0 {
            details.push(time(video.duration as f64));
        }
        if video.removed || video.blocked {
            details.push("entfernt".into());
        }
        let info = details.join(" · ");
        let surface = if library_row {
            self.clickable_row(play.clone(), current, cx)
        } else {
            div()
                .id(SharedString::from(format!("track-{id}")))
                .mb_2()
                .rounded_lg()
                .bg(rgb(if current { p.soft } else { p.panel }))
        };
        let mut row = surface.p_3().flex().flex_col().gap_2().child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .when(!library_row, |row| {
                    row.child(self.icon_button(glyph, label, play.clone(), current, cx))
                })
                .child(
                    div()
                        .id(SharedString::from(format!("title-{id}")))
                        .flex_1()
                        .min_w_0()
                        .when(!library_row, |title| {
                            title.cursor_pointer().on_click(cx.listener(
                                move |this, _, window, cx| this.act(play.clone(), window, cx),
                            ))
                        })
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .line_clamp(2)
                                .child(video.title.clone()),
                        )
                        .when(!info.is_empty(), |title| {
                            title.child(
                                div()
                                    .mt_1()
                                    .text_size(px(10.))
                                    .text_color(rgb(p.muted))
                                    .truncate()
                                    .child(info),
                            )
                        }),
                )
                .when(self.page == Page::Playlists && self.favorites, |row| {
                    row.child(self.icon_button(
                        "heart",
                        "Aus Favoriten entfernen",
                        Action::FavoriteVideo(video.id.clone()),
                        true,
                        cx,
                    ))
                })
                .child(self.icon_button(
                    if self.add_to_playlist.is_some() {
                        "plus"
                    } else {
                        "more"
                    },
                    if self.add_to_playlist.is_some() {
                        "Zu Playlist hinzufügen"
                    } else {
                        "Titel verwalten"
                    },
                    if self.add_to_playlist.is_some() {
                        Action::AddTrack(video.id.clone())
                    } else {
                        Action::EditVideo(video.id.clone())
                    },
                    false,
                    cx,
                )),
        );
        if let Some(playlist) = playlist {
            let manual = self
                .library
                .playlists
                .iter()
                .find(|p| p.id == playlist)
                .is_some_and(|p| p.kind == "manual");
            let mut actions = div().flex().gap_2();
            if manual {
                actions = actions
                    .child(self.button(
                        "Hoch",
                        Action::Item(playlist.into(), video.id.clone(), "up".into()),
                        false,
                        cx,
                    ))
                    .child(self.button(
                        "Runter",
                        Action::Item(playlist.into(), video.id.clone(), "down".into()),
                        false,
                        cx,
                    ));
            }
            row = row.child(actions.child(self.button(
                "Aus Playlist entfernen",
                Action::Item(playlist.into(), video.id.clone(), "remove".into()),
                false,
                cx,
            )));
        }
        row.into_any_element()
    }
    fn pagination(&self, total: usize, cx: &Context<Self>) -> AnyElement {
        self.pagination_at(
            total,
            30,
            self.page_index,
            (Action::PrevPage, Action::NextPage),
            cx,
        )
    }
    fn pagination_at(
        &self,
        total: usize,
        size: usize,
        page: usize,
        actions: (Action, Action),
        cx: &Context<Self>,
    ) -> AnyElement {
        let page = page.min(total.saturating_sub(1) / size);
        let mut row = div().flex().items_center().justify_between().gap_2().py_4();
        if page > 0 {
            row = row.child(self.button("Zurück", actions.0, false, cx));
        }
        if total > size {
            row = row.child(format!("{} / {}", page + 1, total.div_ceil(size)));
        }
        if (page + 1) * size < total {
            row = row.child(self.button("Weiter", actions.1, false, cx));
        }
        row.into_any_element()
    }
    fn playlist_row(
        &self,
        title: &str,
        count: usize,
        favorites: bool,
        action: Action,
        cx: &Context<Self>,
    ) -> AnyElement {
        let p = self.palette;
        self.clickable_row(action, false, cx)
            .p_3()
            .min_h(px(74.))
            .flex()
            .items_center()
            .gap_3()
            .child(
                div()
                    .size(px(44.))
                    .flex_shrink_0()
                    .rounded_lg()
                    .bg(rgb(p.soft))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(
                        if favorites {
                            "heart-filled"
                        } else {
                            "playlist"
                        },
                        p.accent,
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(title.to_owned()),
                    )
                    .child(
                        div()
                            .mt_1()
                            .text_size(px(11.))
                            .text_color(rgb(p.muted))
                            .child(format!("{count} Titel")),
                    ),
            )
            .child(icon("chevron", p.muted).flex_shrink_0())
            .into_any_element()
    }

    fn playlists_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let selected = self
            .playlist
            .as_ref()
            .and_then(|id| {
                self.library
                    .playlists
                    .iter()
                    .find(|playlist| &playlist.id == id)
            })
            .cloned();
        let favorites = domain::favorite_videos(&self.library);
        if self.favorites && favorites.is_empty() {
            self.favorites = false;
        }
        let title = if self.favorites {
            "Favoriten"
        } else {
            selected
                .as_ref()
                .map(|playlist| playlist.name.as_str())
                .unwrap_or("Playlists")
        };
        let mut content = div()
            .id("playlists-scroll")
            .size_full()
            .overflow_y_scroll()
            .p_5()
            .child(self.section_title(title, None));
        if self.favorites {
            content = content.child(div().mb_4().child(self.icon_button(
                "play",
                "Favoriten abspielen",
                Action::PlayFavorites,
                true,
                cx,
            )));
            self.page_index = self.page_index.min(favorites.len().saturating_sub(1) / 30);
            for video in favorites.iter().skip(self.page_index * 30).take(30) {
                content = content.child(self.track(video, None, cx));
            }
            content = content.child(self.pagination(favorites.len(), cx));
        } else if let Some(playlist) = selected {
            let mut actions = div()
                .flex()
                .items_center()
                .gap_2()
                .mb_4()
                .child(self.icon_button(
                    "play",
                    "Playlist abspielen",
                    Action::PlayPlaylist(playlist.id.clone()),
                    true,
                    cx,
                ));
            if playlist.kind == "manual" {
                actions = actions.child(self.icon_button(
                    "plus",
                    "Titel hinzufügen",
                    Action::FillPlaylist,
                    false,
                    cx,
                ));
            }
            actions = actions
                .child(self.icon_button(
                    "edit",
                    "Playlist umbenennen",
                    Action::EditPlaylist(playlist.id.clone()),
                    false,
                    cx,
                ))
                .child(self.button(
                    "Exportieren",
                    Action::Export(Some(playlist.id.clone())),
                    false,
                    cx,
                ))
                .child(div().flex_1())
                .child(self.icon_button(
                    "trash",
                    "Playlist entfernen",
                    Action::DeletePlaylist(playlist.id.clone()),
                    false,
                    cx,
                ));
            content = content.child(actions);
            let videos = domain::select_videos(
                &self.library,
                &Selection {
                    playlist_id: Some(playlist.id.clone()),
                    show_hidden: true,
                    ..Default::default()
                },
            );
            self.page_index = self.page_index.min(videos.len().saturating_sub(1) / 30);
            if videos.is_empty() {
                content = content.child(self.empty("Noch keine Titel"));
            }
            for video in videos.iter().skip(self.page_index * 30).take(30) {
                content = content.child(self.track(video, Some(&playlist.id), cx));
            }
            content = content.child(self.pagination(videos.len(), cx));
        } else {
            content = content.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .mb_4()
                    .child(self.icon_button(
                        "plus",
                        "Playlist erstellen",
                        Action::NewPlaylist,
                        true,
                        cx,
                    ))
                    .child(self.button("Importieren", Action::Import, false, cx))
                    .child(self.button("Exportieren", Action::Export(None), false, cx)),
            );
            if !favorites.is_empty() {
                content = content.child(self.playlist_row(
                    "Favoriten",
                    favorites.len(),
                    true,
                    Action::Favorites,
                    cx,
                ));
            }
            if self.library.playlists.is_empty() && favorites.is_empty() {
                content = content.child(self.empty("Noch keine Playlists"));
            }
            for playlist in &self.library.playlists {
                content = content.child(self.playlist_row(
                    &playlist.name,
                    self.playlist_videos(&playlist.id).len(),
                    false,
                    Action::Playlist(playlist.id.clone()),
                    cx,
                ));
            }
        }
        content.into_any_element()
    }
    fn setting_row(
        &self,
        label: &str,
        value: &str,
        action: Action,
        active: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        div()
            .py_3()
            .border_b_1()
            .border_color(rgb(self.palette.line))
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(div().flex_1().min_w_0().child(label.to_owned()))
            .child(self.button(value, action, active, cx))
            .into_any_element()
    }
    fn settings_view(&self, cx: &Context<Self>) -> AnyElement {
        let p = self.palette;
        let yn = |v| if v { "Ein" } else { "Aus" };
        let version = format!("still. {}", env!("CARGO_PKG_VERSION"));
        let (update_label, update_button) = match &self.updates.status {
            UpdateStatus::Idle => (version, Some("Prüfen")),
            UpdateStatus::Checking => (format!("{version} · Prüft …"), None),
            UpdateStatus::Current => (format!("{version} · Aktuell"), Some("Prüfen")),
            UpdateStatus::Available(pkg) => (
                format!("Update auf {}", pkg.version),
                Some("Installieren & neu starten"),
            ),
            UpdateStatus::Downloading => ("Update wird vorbereitet …".into(), None),
            UpdateStatus::Ready(_) => ("Update bereit".into(), Some("Neu starten")),
            UpdateStatus::Failed(_) => (version, Some("Erneut prüfen")),
        };
        div()
            .id("settings-scroll")
            .size_full()
            .overflow_y_scroll()
            .p_5()
            .child(self.section_title("Optionen", None))
            .child(div().mb_4().child(self.action_row(
                "Kanäle verwalten",
                "library",
                Action::ManageChannels,
                false,
                cx,
            )))
            .child(self.setting_row(
                "Darstellung",
                match self.settings.theme.as_str() {
                    "light" => "Hell",
                    "dark" => "Dunkel",
                    _ => "System",
                },
                Action::Setting("theme"),
                false,
                cx,
            ))
            .child(self.setting_row(
                "Immer im Vordergrund",
                yn(self.settings.always_on_top),
                Action::Setting("top"),
                self.settings.always_on_top,
                cx,
            ))
            .child(
                div()
                    .mt_6()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Kanalindexierung"),
            )
            .child(self.setting_row(
                "Methode",
                if self.settings.index_backend == "api" {
                    "YouTube API"
                } else {
                    "yt-dlp"
                },
                Action::Setting("index"),
                false,
                cx,
            ))
            .child(self.setting_row(
                "Einträge je Rubrik",
                &if self.settings.max_videos == 0 {
                    "Alle".into()
                } else {
                    self.settings.max_videos.to_string()
                },
                Action::Setting("limit"),
                false,
                cx,
            ))
            .child(self.setting_row(
                "Streams einbeziehen",
                yn(self.settings.include_live),
                Action::Setting("live"),
                self.settings.include_live,
                cx,
            ))
            .child(
                div()
                    .mt_6()
                    .mb_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Optionale YouTube-API"),
            )
            .child(
                div()
                    .mb_3()
                    .text_size(px(11.))
                    .text_color(rgb(p.muted))
                    .child(if self.library.key_configured {
                        "Schlüssel gespeichert"
                    } else {
                        "yt-dlp benötigt keinen Schlüssel."
                    }),
            )
            .child(self.key_input.clone())
            .child(
                div()
                    .mt_3()
                    .flex()
                    .gap_2()
                    .child(self.button("Speichern", Action::SaveKey, true, cx))
                    .child(self.button("Schlüssel löschen", Action::ClearKey, false, cx)),
            )
            .child(
                div()
                    .mt_6()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Datenordner"),
            )
            .child(
                div()
                    .mt_2()
                    .text_size(px(11.))
                    .text_color(rgb(p.muted))
                    .child(self.library.data_directory.clone()),
            )
            .child(
                div()
                    .mt_5()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .text_size(px(13.))
                            .child(update_label),
                    )
                    .when_some(update_button, |row, label| {
                        row.child(self.button(label, Action::Update, false, cx))
                    }),
            )
            .when_some(
                match &self.updates.status {
                    UpdateStatus::Failed(msg) => Some(msg),
                    _ => None,
                },
                |view, msg| {
                    view.child(
                        div()
                            .mt_2()
                            .text_size(px(11.))
                            .text_color(rgb(p.muted))
                            .child(msg.clone()),
                    )
                },
            )
            .into_any_element()
    }
    fn dialog_view(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let p = self.palette;
        let dialog = self.dialog.clone().unwrap();
        let title: String;
        let mut elements: Vec<AnyElement> = vec![];
        match dialog {
            Dialog::Playlist(id, _) => {
                title = if id.is_some() {
                    "Playlist umbenennen"
                } else {
                    "Neue Playlist"
                }
                .into();
                elements.push(self.name_input.clone().into_any_element());
                elements.push(self.button("Speichern", Action::SaveDialog, true, cx));
            }
            Dialog::Channel => {
                title = "Kanal hinzufügen".into();
                elements.push(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(p.muted))
                        .child("YouTube-Kanal-URL oder @Handle")
                        .into_any_element(),
                );
                elements.push(self.name_input.clone().into_any_element());
                elements.push(self.button("Hinzufügen", Action::SaveDialog, true, cx));
            }
            Dialog::Channels => {
                title = "Kanäle verwalten".into();
                elements.push(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(self.icon_button(
                            "plus",
                            "Kanal hinzufügen",
                            Action::AddChannel,
                            true,
                            cx,
                        ))
                        .child(self.icon_button(
                            "refresh",
                            "Aktive Kanäle indexieren",
                            Action::Index(None),
                            false,
                            cx,
                        ))
                        .child(self.button("Gesamtabgleich", Action::IndexFull(None), false, cx))
                        .into_any_element(),
                );
                let mut channels = self.library.channels.clone();
                domain::sort_channels(&mut channels);
                let page = self
                    .dialog_page_index
                    .min(channels.len().saturating_sub(1) / 30);
                if channels.is_empty() {
                    elements.push(self.empty("Noch keine Kanäle"));
                }
                for mut channel in channels.iter().skip(page * 30).take(30).cloned() {
                    channel.video_count = self
                        .library
                        .videos
                        .iter()
                        .filter(|video| {
                            video.channel_id.as_deref() == Some(channel.id.as_str())
                                && domain::can_play(video)
                        })
                        .count() as u64;
                    elements.push(self.channel_row(&channel, true, cx));
                }
                elements.push(self.pagination_at(
                    channels.len(),
                    30,
                    page,
                    (Action::DialogPrevPage, Action::DialogNextPage),
                    cx,
                ));
            }
            Dialog::ChannelActions(id) => {
                if let Some(channel) = self
                    .library
                    .channels
                    .iter()
                    .find(|channel| channel.id == id)
                {
                    title = channel.name.clone();
                    elements.push(self.action_row(
                        "Auf YouTube öffnen",
                        "external",
                        Action::OpenYoutubeChannel(channel.url.clone()),
                        false,
                        cx,
                    ));
                    elements.push(self.action_row(
                        "Titel anzeigen",
                        "library",
                        Action::Channel(id.clone()),
                        false,
                        cx,
                    ));
                    elements.push(self.action_row(
                        "Indexieren",
                        "refresh",
                        Action::Index(Some(id.clone())),
                        false,
                        cx,
                    ));
                    elements.push(self.action_row(
                        "Alle Titel neu erfassen",
                        "refresh",
                        Action::IndexFull(Some(id.clone())),
                        false,
                        cx,
                    ));
                    elements.push(self.setting_row(
                        "Im Gesamtabgleich",
                        if channel.enabled { "Ein" } else { "Aus" },
                        Action::ToggleChannel(id.clone()),
                        channel.enabled,
                        cx,
                    ));
                    if let Some(error) = &channel.last_error {
                        elements.push(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(0xe692a1))
                                .child(error.clone())
                                .into_any_element(),
                        );
                    }
                    elements.push(self.action_row(
                        "Kanal entfernen",
                        "trash",
                        Action::RemoveChannel(id),
                        false,
                        cx,
                    ));
                } else {
                    title = "Kanal nicht mehr vorhanden".into();
                }
            }
            Dialog::SaveLink => {
                title = "Video hinzufügen".into();
                elements.push(self.name_input.clone().into_any_element());
                elements.push(
                    div()
                        .flex()
                        .gap_2()
                        .child(self.button("Speichern", Action::SaveDialog, true, cx))
                        .child(self.button("Abspielen", Action::PlayLink, false, cx))
                        .into_any_element(),
                );
            }
            Dialog::Confirm {
                title: heading,
                message,
                ..
            } => {
                title = heading;
                elements.push(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(p.muted))
                        .child(message)
                        .into_any_element(),
                );
                elements.push(self.action_row("Entfernen", "trash", Action::Confirm, true, cx));
            }
            Dialog::Video(id) => {
                elements.push(self.action_row(
                    "Auf YouTube öffnen",
                    "external",
                    Action::OpenYoutube(id.clone()),
                    false,
                    cx,
                ));
                if let Some(video) = self.library.videos.iter().find(|video| video.id == id) {
                    title = video.title.clone();
                    elements.push(self.action_row(
                        if video.favorite {
                            "Aus Favoriten entfernen"
                        } else {
                            "Zu Favoriten hinzufügen"
                        },
                        "heart",
                        Action::FavoriteVideo(id.clone()),
                        video.favorite,
                        cx,
                    ));
                    if video.removed || video.blocked {
                        elements.push(self.action_row(
                            "Wiederherstellen",
                            "restore",
                            Action::RestoreVideo(id.clone()),
                            false,
                            cx,
                        ));
                    } else {
                        elements.push(self.action_row(
                            "Aus Bibliothek entfernen",
                            "trash",
                            Action::RemoveVideo(id.clone()),
                            false,
                            cx,
                        ));
                    }
                    elements.push(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Zu Playlist hinzufügen")
                            .into_any_element(),
                    );
                    for playlist in self
                        .library
                        .playlists
                        .iter()
                        .filter(|playlist| playlist.kind == "manual")
                    {
                        elements.push(self.action_row(
                            &playlist.name,
                            "plus",
                            Action::AddToPlaylist(playlist.id.clone()),
                            playlist.items.contains(&id),
                            cx,
                        ));
                    }
                    elements.push(self.action_row(
                        "Neue Playlist",
                        "plus",
                        Action::NewPlaylist,
                        false,
                        cx,
                    ));
                } else {
                    title = "Direktlink".into();
                    elements.push(
                        div()
                            .child("Dieser Titel ist noch nicht in der Bibliothek.")
                            .into_any_element(),
                    );
                }
            }
        }
        let contents = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .justify_between()
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_clamp(3)
                            .child(title),
                    )
                    .child(self.icon_button("close", "Schließen", Action::CloseDialog, false, cx)),
            )
            .children(elements);
        let sheet = div()
            .id("dialog-sheet")
            .w(if self.effective_compact {
                window.viewport_size().width
            } else {
                px(460.)
            })
            .max_h(window.viewport_size().height - px(64.))
            .p_5()
            .rounded_t_xl()
            .bg(rgb(p.panel))
            .border_1()
            .border_color(rgb(p.line))
            .shadow_lg()
            .overflow_y_scroll()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(contents);
        div()
            .id("dialog-backdrop")
            .occlude()
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .absolute()
            .inset_0()
            .bg(rgba(0x070612bb))
            .flex()
            .items_end()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.act(Action::CloseDialog, window, cx);
                }),
            )
            .child(sheet)
            .into_any_element()
    }
}

enum RootView {
    Ready(Entity<RadioApp>),
    Error(String),
}
impl Render for RootView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        match self {
            Self::Ready(app) => app.clone().into_any_element(),
            Self::Error(message) => div()
                .size_full()
                .p_6()
                .bg(rgb(0x171620))
                .text_color(rgb(0xf0edfa))
                .flex()
                .flex_col()
                .gap_5()
                .child(
                    div()
                        .text_size(px(24.))
                        .child("still. konnte nicht starten"),
                )
                .child(message.clone())
                .child(
                    div()
                        .id("quit-error")
                        .p_3()
                        .rounded_lg()
                        .bg(rgb(0x574273))
                        .cursor_pointer()
                        .on_click(|_, _, cx| cx.quit())
                        .child("Beenden"),
                )
                .into_any_element(),
        }
    }
}

pub fn run(state: AppState) -> Result<()> {
    let Some(instance) = crate::desktop::instance::Instance::acquire(&state.directory)? else {
        return Ok(());
    };
    let (events, desktop_events) = mpsc::channel();
    instance.listen(events.clone());
    let library = state.library()?;
    let settings = library.settings.clone();
    let mut navigation = state.db()?.navigation()?;
    let mut navigation_dirty = navigation.prune(&library.channels);
    if navigation
        .current
        .channel()
        .is_some_and(|id| !library.channels.iter().any(|c| c.id == id))
    {
        navigation.current = LibraryView::Channels;
        navigation_dirty = true;
    }
    Application::new()
        .with_assets(Icons)
        .run(move |cx: &mut App| {
            Input::bind_keys(cx);
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let bounds = Bounds::centered(
                None,
                size(px(if settings.compact { 430. } else { 1180. }), px(820.)),
                cx,
            );
            let result = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("still.".into()),
                        appears_transparent: false,
                        ..Default::default()
                    }),
                    is_resizable: false,
                    ..Default::default()
                },
                move |window, cx| {
                    let initialize = (|| -> Result<(Rc<RefCell<Desktop>>, NativePlayer)> {
                        let handle = window.window_handle().map_err(|error| {
                            anyhow::anyhow!("Windows-Fensterhandle nicht verfügbar: {error:?}")
                        })?;
                        let hwnd = match handle.as_raw() {
                            RawWindowHandle::Win32(handle) => handle.hwnd.get(),
                            _ => anyhow::bail!("Diese Version benötigt Windows."),
                        };
                        let desktop = Rc::new(RefCell::new(Desktop::attach(
                            hwnd,
                            settings.compact,
                            events,
                        )?));
                        desktop
                            .borrow_mut()
                            .set_always_on_top(settings.always_on_top)?;
                        let player = NativePlayer::new(desktop.borrow().video_hwnd())?;
                        player.set_volume(settings.volume)?;
                        Ok((desktop, player))
                    })();
                    let (desktop, player) = match initialize {
                        Ok(value) => value,
                        Err(error) => return cx.new(|_| RootView::Error(error.to_string())),
                    };
                    let (work, results) = worker(state.clone());
                    let revision = state.revision();
                    let close_desktop = desktop.clone();
                    let app = cx.new(|cx: &mut Context<RadioApp>| {
                        let name_input = cx.new(|cx| Input::new("Name", cx));
                        let mark = navigation.mark().cloned().unwrap_or_default();
                        let search_input = cx.new(|cx| {
                            let mut input =
                                Input::new(navigation.current.placeholder(), cx).searchable();
                            input.set(mark.search, cx);
                            input
                        });
                        let key_input =
                            cx.new(|cx| Input::new("YouTube-API-Schlüssel", cx).secret());
                        let subscription =
                            cx.subscribe(&search_input, |_, _, _: &InputChanged, cx| {
                                cx.notify();
                            });
                        let executor = cx.background_executor().clone();
                        cx.spawn(async move |this, cx| {
                            loop {
                                executor.timer(Duration::from_millis(80)).await;
                                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                                    break;
                                }
                            }
                        })
                        .detach();
                        let current = library
                            .videos
                            .iter()
                            .filter(|v| domain::can_play(v) && v.last_played > 0)
                            .max_by_key(|v| v.last_played)
                            .cloned();
                        let queue = current
                            .as_ref()
                            .map(|v| vec![v.id.clone()])
                            .unwrap_or_default();
                        let queue_radio = current.as_ref().is_some_and(|v| v.live_status == "live");
                        RadioApp {
                            state,
                            library,
                            settings,
                            effective_compact: true,
                            desktop,
                            desktop_events,
                            player,
                            playback: PlaybackSnapshot::default(),
                            work,
                            results,
                            revision,
                            refresh_pending: false,
                            quitting: false,
                            quit_error: None,
                            updates: Updates::default(),
                            install_on_quit: false,
                            page: Page::Player,
                            navigation,
                            navigation_dirty,
                            last_navigation_save: Instant::now(),
                            playlist: None,
                            favorites: false,
                            show_hidden: mark.hidden,
                            library_scroll: ListState::new(0, ListAlignment::Top, px(180.)),
                            library_results: None,
                            page_index: 0,
                            dialog_page_index: 0,
                            add_to_playlist: None,
                            current,
                            queue,
                            queue_radio,
                            upcoming: OnceCell::new(),
                            history: vec![],
                            failures: HashSet::new(),
                            load_generation: 0,
                            dialog: None,
                            name_input,
                            search_input,
                            key_input,
                            _subscriptions: vec![subscription],
                            notice: None,
                            marquee_overflow: Rc::new(Cell::new(false)),
                            vinyl_motion: Rc::new(RefCell::new(VinylMotion::default())),
                            last_position_save: Instant::now(),
                            last_ui_second: 0,
                            title_started: Instant::now(),
                            seek_bounds: Bounds::default(),
                            volume_bounds: Bounds::default(),
                            dragging_seek: false,
                            stage_hovered: false,
                            dragging_volume: false,
                            last_progress: (false, 0, 0),
                            palette: Palette::dark(),
                        }
                    });
                    let close_app = app.downgrade();
                    window.on_window_should_close(cx, move |_, cx| {
                        let _ = close_app.update(cx, |app, _| app.save_position());
                        let _ = close_desktop.borrow_mut().hide();
                        false
                    });
                    cx.new(|_| RootView::Ready(app))
                },
            );
            if let Err(error) = result {
                rfd::MessageDialog::new()
                    .set_title("still. — Startfehler")
                    .set_description(format!(
                        "Das Fenster konnte nicht gestartet werden: {error}"
                    ))
                    .set_level(rfd::MessageLevel::Error)
                    .show();
                cx.quit();
            }
            cx.activate(true);
        });
    drop(instance);
    Ok(())
}
