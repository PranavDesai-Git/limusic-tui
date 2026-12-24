use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use innertube::{
    AlbumPage, ArtistPage, BrowseItem, Clients, HistoryGroup, InnerTube, PlaylistPage,
    SearchResults, SongItem, YouTubeClient, METADATA_CLIENT,
};
use player::{Player, PlayerEvent};
use rand::seq::SliceRandom;
use tokio::sync::mpsc;

use crate::lyrics::{self, LyricsData};
use crate::resolver::{ResolvedStream, StreamResolver};
use crate::session::LastPlaylist;
use crate::updater::{self, AvailableUpdate, UpdateNotice};

#[derive(Debug, Clone, PartialEq)]
pub enum LyricsState {
    Idle,
    Loading,
    Loaded(LyricsData),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitAction {
    Restart,
    CargoUpdateAndRestart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Library,
    Search,
    Queue,
    Lyrics,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputMode {
    Normal,
    Search,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepeatMode {
    Off,
    All,
    One,
}

impl RepeatMode {
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::All,
            Self::All => Self::One,
            Self::One => Self::Off,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::All => "All",
            Self::One => "One",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryCategory {
    Playlists,
    Albums,
    Artists,
    History,
}

impl LibraryCategory {
    pub const ALL: [LibraryCategory; 4] = [
        LibraryCategory::Playlists,
        LibraryCategory::Albums,
        LibraryCategory::Artists,
        LibraryCategory::History,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Playlists => "Playlists",
            Self::Albums => "Albums",
            Self::Artists => "Artists",
            Self::History => "History",
        }
    }
}

#[derive(Debug, Clone)]
pub enum SearchEntry {
    Header(&'static str),
    Item(BrowseItem),
}

#[derive(Debug, Clone)]
pub enum LibraryEntry {
    Header(String),
    Browse(BrowseItem),
    LocalPlaylist {
        id: i64,
        title: String,
        count: usize,
    },
    Song(SongItem),
}

#[derive(Debug, Clone)]
pub enum DetailPage {
    Album {
        page: AlbumPage,
        selected: usize,
    },
    Playlist {
        source: Option<LastPlaylist>,
        page: PlaylistPage,
        selected: usize,
    },
    Artist {
        page: ArtistPage,
        selected: usize,
    },
}

impl DetailPage {
    pub fn len(&self) -> usize {
        match self {
            Self::Album { page, .. } => page.items.len(),
            Self::Playlist { page, .. } => page.items.len(),
            Self::Artist { page, .. } => {
                let mut count = page.top_songs.len();
                for s in &page.sections {
                    count += 1 + s.items.len(); // section header + items
                }
                count
            }
        }
    }

    pub fn selected(&self) -> usize {
        match self {
            Self::Album { selected, .. }
            | Self::Playlist { selected, .. }
            | Self::Artist { selected, .. } => *selected,
        }
    }

    pub fn set_selected(&mut self, idx: usize) {
        let len = self.len();
        let clamped = if len == 0 { 0 } else { idx.min(len - 1) };
        match self {
            Self::Album { selected, .. }
            | Self::Playlist { selected, .. }
            | Self::Artist { selected, .. } => *selected = clamped,
        }
    }
}

#[derive(Debug, Clone)]
pub enum PromptAction {
    CreateLocalPlaylist,
    CreateRemotePlaylist,
    RenamePlaylist(LastPlaylist),
}

#[derive(Debug, Clone)]
pub enum ConfirmAction {
    DeletePlaylist(LastPlaylist),
}

#[derive(Debug, Clone)]
pub enum Modal {
    CreatePlaylistTarget {
        selected: usize,
    },
    TextPrompt {
        title: String,
        buffer: String,
        action: PromptAction,
    },
    Confirm {
        message: String,
        action: ConfirmAction,
    },
    PlaylistPicker {
        song: SongItem,
        playlists: Vec<LastPlaylist>,
        selected: usize,
        loading: bool,
    },
}

pub struct PlaylistOpDone {
    pub message: String,
    pub reload: Option<LastPlaylist>,
    pub refresh_library: bool,
    pub pop_detail: bool,
}

pub enum BgEvent {
    SearchLoaded {
        query: String,
        result: Result<SearchResults, String>,
    },
    LibraryLoaded {
        category: LibraryCategory,
        result: Result<Vec<LibraryEntry>, String>,
    },
    AlbumLoaded {
        result: Result<AlbumPage, String>,
    },
    PlaylistLoaded {
        source: Option<LastPlaylist>,
        result: Result<PlaylistPage, String>,
    },
    ArtistLoaded {
        result: Result<ArtistPage, String>,
    },
    RadioLoaded {
        queue_generation: u64,
        result: Result<Vec<SongItem>, String>,
    },
    StreamResolved {
        generation: u64,
        queue_index: usize,
        result: Result<ResolvedStream, String>,
    },
    NextPreloaded {
        generation: u64,
        result: Result<ResolvedStream, String>,
    },
    PlaylistOp(Result<PlaylistOpDone, String>),
    PickerPlaylistsLoaded(Vec<LastPlaylist>),
    AudioOutputUnplugged,
    UpdateNotice(UpdateNotice),
    ManualUpdateCheck(Result<Option<AvailableUpdate>, String>),
    LyricsLoaded {
        video_id: String,
        data: LyricsData,
    },
}

pub struct App {
    pub it: InnerTube,
    pub clients: Arc<Clients>,
    pub resolver: StreamResolver,
    pub player: Player,
    pub bg_tx: mpsc::UnboundedSender<BgEvent>,
    pub auth_label: String,

    pub should_quit: bool,
    pub exit_action: Option<ExitAction>,
    pub show_help: bool,
    pub modal: Option<Modal>,
    pub update_notice: Option<UpdateNotice>,
    pub tab: Tab,
    pub input_mode: InputMode,
    pub status: String,
    pub loading: bool,

    // Search state
    pub search_query: String,
    pub search_entries: Vec<SearchEntry>,
    pub search_idx: usize,

    // Library state
    pub library_focus_cats: bool,
    pub library_cat_idx: usize,
    pub library_entries: Vec<LibraryEntry>,
    pub library_item_idx: usize,

    // Detail navigation stack
    pub detail_stack: Vec<DetailPage>,

    // Playback & Queue state
    pub queue: Vec<SongItem>,
    pub current_idx: Option<usize>,
    pub queue_cursor: usize,
    pub play_generation: u64,
    pub queue_generation: u64,
    pub preloaded_for_gen: Option<u64>,

    pub is_playing: bool,
    pub is_paused: bool,
    pub position_secs: f64,
    pub position_updated_at: Instant,
    pub duration_secs: f64,
    pub volume: i64,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub autoplay: bool,
    pub autoplay_fetched_len: Option<usize>,
    pub radio_in_flight: bool,

    // Lyrics & Kitty animation state
    pub anim_tick: u64,
    pub show_kitty: bool,
    pub lyrics_video_id: Option<String>,
    pub lyrics_state: LyricsState,
    pub lyrics_cache: HashMap<String, LyricsData>,
    pub lyrics_scroll: usize,
    pub lyrics_offset_ms: i64,

    #[cfg(not(target_os = "linux"))]
    pub mpv_device_monitor: crate::audio_watch::MpvDeviceMonitor,
}

impl App {
    pub fn new(
        it: InnerTube,
        clients: Arc<Clients>,
        resolver: StreamResolver,
        player: Player,
        bg_tx: mpsc::UnboundedSender<BgEvent>,
        auth_label: String,
    ) -> Self {
        let volume = player.volume();
        Self {
            it,
            clients,
            resolver,
            player,
            bg_tx,
            auth_label,
            should_quit: false,
            exit_action: None,
            show_help: false,
            modal: None,
            update_notice: None,
            tab: Tab::Library,
            input_mode: InputMode::Normal,
            status: "Ready — press ? for keybindings".to_owned(),
            loading: false,
            search_query: String::new(),
            search_entries: Vec::new(),
            search_idx: 0,
            library_focus_cats: true,
            library_cat_idx: 0,
            library_entries: Vec::new(),
            library_item_idx: 0,
            detail_stack: Vec::new(),
            queue: Vec::new(),
            current_idx: None,
            queue_cursor: 0,
            play_generation: 0,
            queue_generation: 0,
            preloaded_for_gen: None,
            is_playing: false,
            is_paused: false,
            position_secs: 0.0,
            position_updated_at: Instant::now(),
            duration_secs: 0.0,
            volume,
            shuffle: false,
            repeat: RepeatMode::Off,
            autoplay: true,
            autoplay_fetched_len: None,
            radio_in_flight: false,
            anim_tick: 0,
            show_kitty: true,
            lyrics_video_id: None,
            lyrics_state: LyricsState::Idle,
            lyrics_cache: HashMap::new(),
            lyrics_scroll: 0,
            lyrics_offset_ms: 0,
            #[cfg(not(target_os = "linux"))]
            mpv_device_monitor: crate::audio_watch::MpvDeviceMonitor::default(),
        }
    }

    pub fn current_track(&self) -> Option<&SongItem> {
        self.current_idx.and_then(|i| self.queue.get(i))
    }

    pub fn submit_search(&mut self) {
        let query = self.search_query.trim().to_owned();
        if query.is_empty() {
            return;
        }
        self.loading = true;
        self.status = format!("Searching for \"{query}\"...");
        let it = self.it.clone();
        let clients = self.clients.clone();
        let tx = self.bg_tx.clone();
        tokio::spawn(async move {
            let client = clients.get(METADATA_CLIENT).expect("WEB_REMIX");
            let res = it
                .search_all(client, &query, true)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(BgEvent::SearchLoaded { query, result: res });
        });
    }

    pub fn fetch_library(&mut self, category: LibraryCategory) {
        self.loading = true;
        self.status = format!("Loading {}...", category.label());
        let it = self.it.clone();
        let clients = self.clients.clone();
        let tx = self.bg_tx.clone();
        tokio::spawn(async move {
            let client = clients.get(METADATA_CLIENT).expect("WEB_REMIX");
            let result = match category {
                LibraryCategory::Playlists => {
                    let mut entries = Vec::new();
                    let local = crate::session::load_local_playlists();
                    if !local.is_empty() {
                        entries.push(LibraryEntry::Header("Local Playlists".to_owned()));
                        for p in local {
                            entries.push(LibraryEntry::LocalPlaylist {
                                id: p.id,
                                title: p.title,
                                count: p.count,
                            });
                        }
                    }
                    if it.is_logged_in() {
                        match it.library_playlists(client).await {
                            Ok(items) => {
                                if !items.is_empty() {
                                    entries.push(LibraryEntry::Header(
                                        "YouTube Music Playlists".to_owned(),
                                    ));
                                    entries.extend(items.into_iter().map(LibraryEntry::Browse));
                                }
                                Ok(entries)
                            }
                            Err(e) if entries.is_empty() => Err(e.to_string()),
                            Err(_) => Ok(entries),
                        }
                    } else {
                        Ok(entries)
                    }
                }
                LibraryCategory::Albums => it
                    .library_albums(client)
                    .await
                    .map(|items| items.into_iter().map(LibraryEntry::Browse).collect())
                    .map_err(|e| e.to_string()),
                LibraryCategory::Artists => it
                    .library_artists(client)
                    .await
                    .map(|items| items.into_iter().map(LibraryEntry::Browse).collect())
                    .map_err(|e| e.to_string()),
                LibraryCategory::History => {
                    if it.is_logged_in() {
                        it.history(client)
                            .await
                            .map(flatten_history)
                            .map_err(|e| e.to_string())
                    } else {
                        let songs = crate::session::load_local_history(100);
                        let mut entries = Vec::new();
                        if !songs.is_empty() {
                            entries.push(LibraryEntry::Header("Local History".to_owned()));
                            entries.extend(songs.into_iter().map(LibraryEntry::Song));
                        }
                        Ok(entries)
                    }
                }
            };
            let _ = tx.send(BgEvent::LibraryLoaded { category, result });
        });
    }

    pub fn open_local_playlist(&mut self, id: i64, title: &str) {
        self.loading = true;
        self.status = format!("Loading local playlist {title}...");
        let tx = self.bg_tx.clone();
        let title_owned = title.to_owned();
        tokio::spawn(async move {
            let res = crate::session::load_local_playlist_tracks(id).map(|(t, items)| {
                let count = items.len();
                PlaylistPage {
                    title: Some(t),
                    subtitle: Some(format!("Local playlist • {count} tracks")),
                    thumbnail: None,
                    description: None,
                    privacy: None,
                    cover: None,
                    items,
                    continuation: None,
                    owned: true,
                    collaborative: false,
                    sort_menu: None,
                    suggestions: None,
                }
            });
            let _ = tx.send(BgEvent::PlaylistLoaded {
                source: Some(LastPlaylist::Local {
                    id,
                    title: title_owned,
                }),
                result: res,
            });
        });
    }

    pub fn open_remote_playlist(&mut self, id: &str, title: &str) {
        self.loading = true;
        self.status = format!("Loading playlist {title}...");
        let it = self.it.clone();
        let clients = self.clients.clone();
        let tx = self.bg_tx.clone();
        let id_owned = id.to_owned();
        let title_owned = title.to_owned();
        tokio::spawn(async move {
            let client = clients.get(METADATA_CLIENT).expect("WEB_REMIX");
            let res = it
                .playlist(client, &id_owned, None)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(BgEvent::PlaylistLoaded {
                source: Some(LastPlaylist::Remote {
                    id: id_owned,
                    title: title_owned,
                }),
                result: res,
            });
        });
    }

    pub fn open_browse_item(&mut self, item: &BrowseItem) {
        match item.kind {
            "song" => {
                let song = browse_item_to_song(item);
                self.play_single_song(song);
            }
            "album" => {
                self.loading = true;
                self.status = format!("Loading album {}...", item.title);
                let it = self.it.clone();
                let clients = self.clients.clone();
                let tx = self.bg_tx.clone();
                let id = item.id.clone();
                tokio::spawn(async move {
                    let client = clients.get(METADATA_CLIENT).expect("WEB_REMIX");
                    let res = it.album(client, &id).await.map_err(|e| e.to_string());
                    let _ = tx.send(BgEvent::AlbumLoaded { result: res });
                });
            }
            "playlist" => {
                self.open_remote_playlist(&item.id, &item.title);
            }
            "artist" => {
                self.loading = true;
                self.status = format!("Loading artist {}...", item.title);
                let it = self.it.clone();
                let clients = self.clients.clone();
                let tx = self.bg_tx.clone();
                let id = item.id.clone();
                tokio::spawn(async move {
                    let client = clients.get(METADATA_CLIENT).expect("WEB_REMIX");
                    let res = it.artist(client, &id).await.map_err(|e| e.to_string());
                    let _ = tx.send(BgEvent::ArtistLoaded { result: res });
                });
            }
            other => {
                self.status = format!("Unsupported item kind: {other}");
            }
        }
    }

    pub fn play_single_song(&mut self, song: SongItem) {
        let video_id = song.video_id.clone();
        self.queue = vec![song];
        self.queue_cursor = 0;
        self.queue_generation = self.queue_generation.wrapping_add(1);
        self.autoplay_fetched_len = Some(1);
        self.radio_in_flight = false;
        self.play_queue_index(0);
        // Hydrate up-next radio automatically in the background
        self.fetch_radio(&video_id);
    }

    pub fn start_radio(&mut self, seed: SongItem) {
        let title = seed.title.clone();
        self.play_single_song(seed);
        self.status = format!("Starting radio from: {title}...");
    }

    pub fn play_tracks_at(&mut self, tracks: Vec<SongItem>, index: usize) {
        if tracks.is_empty() {
            return;
        }
        let idx = index.min(tracks.len() - 1);
        self.queue = tracks;
        self.queue_cursor = idx;
        self.queue_generation = self.queue_generation.wrapping_add(1);
        self.autoplay_fetched_len = None;
        self.radio_in_flight = false;
        self.play_queue_index(idx);
    }

    pub fn clear_queue(&mut self) {
        self.queue.clear();
        self.current_idx = None;
        self.queue_cursor = 0;
        self.queue_generation = self.queue_generation.wrapping_add(1);
        self.autoplay_fetched_len = None;
        self.radio_in_flight = false;
        self.preloaded_for_gen = None;
        let _ = self.player.stop();
        self.status = "Queue cleared".to_owned();
    }

    pub fn append_to_queue(&mut self, song: SongItem) {
        let title = song.title.clone();
        let was_empty = self.queue.is_empty();
        self.queue.push(song);
        self.status = format!("Added to queue: {title}");
        if was_empty {
            self.play_queue_index(0);
        } else {
            self.maybe_preload_next();
        }
    }

    pub fn play_next_in_queue(&mut self, song: SongItem) {
        let title = song.title.clone();
        if self.queue.is_empty() {
            self.queue.push(song);
            self.play_queue_index(0);
            return;
        }
        let insert_at = self.current_idx.map(|i| i + 1).unwrap_or(0).min(self.queue.len());
        self.queue.insert(insert_at, song);
        self.status = format!("Playing next: {title}");
        self.preloaded_for_gen = None;
        self.maybe_preload_next();
    }

    pub fn fetch_radio(&mut self, video_id: &str) {
        self.radio_in_flight = true;
        let it = self.it.clone();
        let clients = self.clients.clone();
        let tx = self.bg_tx.clone();
        let vid = video_id.to_owned();
        let queue_generation = self.queue_generation;
        tokio::spawn(async move {
            let res = match clients.get(METADATA_CLIENT) {
                Some(client) => fetch_radio_tracks(&it, client, &vid).await,
                None => Err("No metadata client available".to_owned()),
            };
            let _ = tx.send(BgEvent::RadioLoaded {
                queue_generation,
                result: res,
            });
        });
    }

    pub fn play_queue_index(&mut self, index: usize) {
        let Some(track) = self.queue.get(index).cloned() else {
            return;
        };
        self.current_idx = Some(index);
        self.play_generation = self.play_generation.wrapping_add(1);
        self.preloaded_for_gen = None;
        self.position_secs = 0.0;
        self.position_updated_at = Instant::now();
        self.duration_secs = 0.0;
        self.lyrics_offset_ms = 0;
        self.lyrics_scroll = 0;
        self.status = format!("Resolving: {} — {}...", track.title, track.artists);

        let resolver = self.resolver.clone();
        let tx = self.bg_tx.clone();
        let generation = self.play_generation;
        let video_id = track.video_id;

        tokio::spawn(async move {
            let res = resolver.resolve(&video_id).await.map_err(|e| e.to_string());
            let _ = tx.send(BgEvent::StreamResolved {
                generation,
                queue_index: index,
                result: res,
            });
        });

        self.ensure_lyrics_for_current();
        self.maybe_autoplay_radio(index);
    }

    pub fn effective_position_secs(&self) -> f64 {
        let pos = if self.is_playing && !self.is_paused {
            self.position_secs + self.position_updated_at.elapsed().as_secs_f64()
        } else {
            self.position_secs
        };
        if self.duration_secs > 0.0 {
            pos.min(self.duration_secs)
        } else {
            pos
        }
    }

    pub fn ensure_lyrics_for_current(&mut self) {
        let Some(track) = self.current_track().cloned() else {
            self.lyrics_video_id = None;
            self.lyrics_state = LyricsState::Idle;
            return;
        };
        if self.lyrics_video_id.as_deref() == Some(&track.video_id)
            && !matches!(self.lyrics_state, LyricsState::Idle)
        {
            return;
        }
        self.lyrics_video_id = Some(track.video_id.clone());
        self.lyrics_scroll = 0;
        if let Some(cached) = self.lyrics_cache.get(&track.video_id).cloned() {
            self.lyrics_state = LyricsState::Loaded(cached);
            return;
        }
        self.lyrics_state = LyricsState::Loading;
        let it = self.it.clone();
        let clients = self.clients.clone();
        let tx = self.bg_tx.clone();
        tokio::spawn(async move {
            let data = lyrics::fetch_lyrics(&it, &clients, &track).await;
            let _ = tx.send(BgEvent::LyricsLoaded {
                video_id: track.video_id,
                data,
            });
        });
    }

    pub fn nudge_lyrics_offset(&mut self, delta_ms: i64) {
        self.lyrics_offset_ms += delta_ms;
        let secs = self.lyrics_offset_ms as f64 / 1000.0;
        self.status = format!("Lyrics sync offset: {secs:+.2}s");
    }

    pub fn toggle_kitty(&mut self) {
        self.show_kitty = !self.show_kitty;
        self.status = format!(
            "Vibing kitty: {}",
            if self.show_kitty { "ON" } else { "OFF" }
        );
    }

    pub fn maybe_autoplay_radio(&mut self, index: usize) {
        if !should_autoplay_radio(
            self.autoplay,
            self.repeat,
            self.queue.len(),
            index,
            self.autoplay_fetched_len,
            self.radio_in_flight,
        ) {
            return;
        }
        if let Some(seed_vid) = self.queue.last().map(|t| t.video_id.clone()) {
            self.autoplay_fetched_len = Some(self.queue.len());
            self.fetch_radio(&seed_vid);
        }
    }

    fn next_index(&self) -> Option<usize> {
        let cur = self.current_idx?;
        if self.queue.is_empty() {
            return None;
        }
        if self.repeat == RepeatMode::One {
            return Some(cur);
        }
        if cur + 1 < self.queue.len() {
            Some(cur + 1)
        } else if self.repeat == RepeatMode::All {
            Some(0)
        } else {
            None
        }
    }

    fn maybe_preload_next(&mut self) {
        if self.preloaded_for_gen == Some(self.play_generation) {
            return;
        }
        let Some(next_idx) = self.next_index() else {
            return;
        };
        if Some(next_idx) == self.current_idx && self.repeat == RepeatMode::One {
            return;
        }
        let Some(next_track) = self.queue.get(next_idx).cloned() else {
            return;
        };
        self.preloaded_for_gen = Some(self.play_generation);
        let resolver = self.resolver.clone();
        let tx = self.bg_tx.clone();
        let generation = self.play_generation;
        let video_id = next_track.video_id;

        tokio::spawn(async move {
            let res = resolver.resolve(&video_id).await.map_err(|e| e.to_string());
            let _ = tx.send(BgEvent::NextPreloaded {
                generation,
                result: res,
            });
        });
    }

    pub fn next_track(&mut self) {
        if let Some(next_idx) = self.next_index() {
            self.play_queue_index(next_idx);
        } else {
            let _ = self.player.stop();
            self.is_playing = false;
            self.status = "End of queue".to_owned();
        }
    }

    pub fn prev_track(&mut self) {
        if self.position_secs > 3.0 {
            let _ = self.player.seek(0.0);
            return;
        }
        if let Some(cur) = self.current_idx {
            if cur > 0 {
                self.play_queue_index(cur - 1);
            } else if self.repeat == RepeatMode::All && !self.queue.is_empty() {
                self.play_queue_index(self.queue.len() - 1);
            } else {
                let _ = self.player.seek(0.0);
            }
        }
    }

    pub fn toggle_shuffle(&mut self) {
        self.shuffle = !self.shuffle;
        if self.shuffle && self.queue.len() > 1 {
            let cur_video = self.current_track().map(|t| t.video_id.clone());
            let mut rng = rand::thread_rng();
            self.queue.shuffle(&mut rng);
            if let Some(vid) = cur_video {
                if let Some(pos) = self.queue.iter().position(|t| t.video_id == vid) {
                    self.queue.swap(0, pos);
                    self.current_idx = Some(0);
                }
            }
            self.preloaded_for_gen = None;
            self.maybe_preload_next();
        }
        self.status = format!("Shuffle: {}", if self.shuffle { "ON" } else { "OFF" });
    }

    pub fn cycle_repeat(&mut self) {
        self.repeat = self.repeat.next();
        let _ = self.player.set_loop_file(self.repeat == RepeatMode::One);
        self.status = format!("Repeat: {}", self.repeat.label());
        if self.repeat == RepeatMode::Off {
            if let Some(idx) = self.current_idx {
                self.maybe_autoplay_radio(idx);
            }
        }
    }

    pub fn toggle_autoplay(&mut self) {
        self.autoplay = !self.autoplay;
        self.status = format!(
            "Autoplay radio: {}",
            if self.autoplay { "ON" } else { "OFF" }
        );
        if self.autoplay {
            if let Some(idx) = self.current_idx {
                self.maybe_autoplay_radio(idx);
            }
        }
    }

    pub fn adjust_volume(&mut self, delta: i64) {
        let new_vol = (self.volume + delta).clamp(0, 100);
        if self.player.set_volume(new_vol).is_ok() {
            self.volume = new_vol;
        }
    }

    pub fn seek_relative(&mut self, delta_secs: f64) {
        if !self.is_playing && !self.is_paused {
            return;
        }
        let target = (self.position_secs + delta_secs).max(0.0);
        let target = if self.duration_secs > 0.0 {
            target.min(self.duration_secs)
        } else {
            target
        };
        if self.player.seek(target).is_ok() {
            self.position_secs = target;
            self.position_updated_at = Instant::now();
        }
    }

    pub fn start_create_playlist(&mut self) {
        if self.it.is_logged_in() {
            self.modal = Some(Modal::CreatePlaylistTarget { selected: 0 });
        } else {
            self.modal = Some(Modal::TextPrompt {
                title: "New Local Playlist".to_owned(),
                buffer: String::new(),
                action: PromptAction::CreateLocalPlaylist,
            });
        }
    }

    pub fn open_rename_playlist(&mut self, pl: LastPlaylist) {
        let current_title = match &pl {
            LastPlaylist::Local { title, .. } | LastPlaylist::Remote { title, .. } => title.clone(),
        };
        self.modal = Some(Modal::TextPrompt {
            title: "Rename Playlist".to_owned(),
            buffer: current_title,
            action: PromptAction::RenamePlaylist(pl),
        });
    }

    pub fn open_delete_playlist(&mut self, pl: LastPlaylist) {
        let title = match &pl {
            LastPlaylist::Local { title, .. } | LastPlaylist::Remote { title, .. } => title.clone(),
        };
        self.modal = Some(Modal::Confirm {
            message: format!("Delete playlist \"{title}\"?"),
            action: ConfirmAction::DeletePlaylist(pl),
        });
    }

    pub fn open_playlist_picker(&mut self, song: SongItem) {
        let mut playlists: Vec<LastPlaylist> = crate::session::load_local_playlists()
            .into_iter()
            .map(|p| LastPlaylist::Local {
                id: p.id,
                title: p.title,
            })
            .collect();

        if self.library_cat_idx == 0 {
            for entry in &self.library_entries {
                if let LibraryEntry::Browse(item) = entry {
                    if item.kind == "playlist" {
                        playlists.push(LastPlaylist::Remote {
                            id: item.id.clone(),
                            title: item.title.clone(),
                        });
                    }
                }
            }
        }

        let loading = self.it.is_logged_in();
        if playlists.is_empty() && !loading {
            self.status = "No playlists yet — press 'c' in Library to create one".to_owned();
            return;
        }

        if loading {
            let it = self.it.clone();
            let clients = self.clients.clone();
            let tx = self.bg_tx.clone();
            tokio::spawn(async move {
                let mut remote = Vec::new();
                if let Some(client) = clients.get(METADATA_CLIENT) {
                    if let Ok(items) = it.library_playlists(client).await {
                        for item in items {
                            if item.kind == "playlist" {
                                remote.push(LastPlaylist::Remote {
                                    id: item.id,
                                    title: item.title,
                                });
                            }
                        }
                    }
                }
                let _ = tx.send(BgEvent::PickerPlaylistsLoaded(remote));
            });
        }

        self.modal = Some(Modal::PlaylistPicker {
            song,
            playlists,
            selected: 0,
            loading,
        });
    }

    pub fn execute_prompt(&mut self, action: PromptAction, input: String) {
        let trimmed = input.trim().to_owned();
        if trimmed.is_empty() {
            self.status = "Title cannot be empty".to_owned();
            return;
        }
        match action {
            PromptAction::CreateLocalPlaylist => {
                match crate::session::create_local_playlist(&trimmed) {
                    Ok(_) => {
                        self.status = format!("Created local playlist: {trimmed}");
                        if self.library_cat_idx == 0 {
                            self.fetch_library(LibraryCategory::Playlists);
                        }
                    }
                    Err(e) => self.status = format!("Create failed: {e}"),
                }
            }
            PromptAction::CreateRemotePlaylist => {
                self.status = format!("Creating YouTube playlist: {trimmed}...");
                let it = self.it.clone();
                let clients = self.clients.clone();
                let tx = self.bg_tx.clone();
                tokio::spawn(async move {
                    let res = match clients.get(METADATA_CLIENT) {
                        Some(client) => it
                            .create_playlist(client, &trimmed)
                            .await
                            .map(|_| PlaylistOpDone {
                                message: format!("Created YouTube playlist: {trimmed}"),
                                reload: None,
                                refresh_library: true,
                                pop_detail: false,
                            })
                            .map_err(|e| e.to_string()),
                        None => Err("No metadata client".to_owned()),
                    };
                    let _ = tx.send(BgEvent::PlaylistOp(res));
                });
            }
            PromptAction::RenamePlaylist(pl) => match pl {
                LastPlaylist::Local { id, .. } => {
                    match crate::session::rename_local_playlist(id, &trimmed) {
                        Ok(()) => {
                            self.status = format!("Renamed playlist to: {trimmed}");
                            if let Some(DetailPage::Playlist {
                                source: Some(LastPlaylist::Local { id: open_id, title }),
                                page,
                                ..
                            }) = self.detail_stack.last_mut()
                            {
                                if *open_id == id {
                                    *title = trimmed.clone();
                                    page.title = Some(trimmed);
                                }
                            }
                            if self.library_cat_idx == 0 {
                                self.fetch_library(LibraryCategory::Playlists);
                            }
                        }
                        Err(e) => self.status = format!("Rename failed: {e}"),
                    }
                }
                LastPlaylist::Remote { id, .. } => {
                    self.status = format!("Renaming playlist to: {trimmed}...");
                    let it = self.it.clone();
                    let clients = self.clients.clone();
                    let tx = self.bg_tx.clone();
                    tokio::spawn(async move {
                        let res = match clients.get(METADATA_CLIENT) {
                            Some(client) => it
                                .playlist_edit_details(client, &id, Some(&trimmed), None, None)
                                .await
                                .map(|_| PlaylistOpDone {
                                    message: format!("Renamed playlist to: {trimmed}"),
                                    reload: Some(LastPlaylist::Remote {
                                        id,
                                        title: trimmed,
                                    }),
                                    refresh_library: true,
                                    pop_detail: false,
                                })
                                .map_err(|e| e.to_string()),
                            None => Err("No metadata client".to_owned()),
                        };
                        let _ = tx.send(BgEvent::PlaylistOp(res));
                    });
                }
            },
        }
    }

    pub fn execute_confirm(&mut self, action: ConfirmAction) {
        match action {
            ConfirmAction::DeletePlaylist(pl) => match pl {
                LastPlaylist::Local { id, title } => {
                    match crate::session::delete_local_playlist(id) {
                        Ok(()) => {
                            self.status = format!("Deleted local playlist: {title}");
                            if matches!(
                                self.detail_stack.last(),
                                Some(DetailPage::Playlist {
                                    source: Some(LastPlaylist::Local { id: open_id, .. }),
                                    ..
                                }) if *open_id == id
                            ) {
                                self.detail_stack.pop();
                            }
                            if self.library_cat_idx == 0 {
                                self.fetch_library(LibraryCategory::Playlists);
                            }
                        }
                        Err(e) => self.status = format!("Delete failed: {e}"),
                    }
                }
                LastPlaylist::Remote { id, title } => {
                    self.status = format!("Deleting YouTube playlist: {title}...");
                    let it = self.it.clone();
                    let clients = self.clients.clone();
                    let tx = self.bg_tx.clone();
                    let pop_detail = matches!(
                        self.detail_stack.last(),
                        Some(DetailPage::Playlist {
                            source: Some(LastPlaylist::Remote { id: open_id, .. }),
                            ..
                        }) if *open_id == id
                    );
                    tokio::spawn(async move {
                        let res = match clients.get(METADATA_CLIENT) {
                            Some(client) => it
                                .delete_playlist(client, &id)
                                .await
                                .map(|_| PlaylistOpDone {
                                    message: format!("Deleted YouTube playlist: {title}"),
                                    reload: None,
                                    refresh_library: true,
                                    pop_detail,
                                })
                                .map_err(|e| e.to_string()),
                            None => Err("No metadata client".to_owned()),
                        };
                        let _ = tx.send(BgEvent::PlaylistOp(res));
                    });
                }
            },
        }
    }

    pub fn add_song_to_playlist(&mut self, pl: LastPlaylist, song: SongItem) {
        let song_title = song.title.clone();
        match pl {
            LastPlaylist::Local { id, title } => {
                match crate::session::add_track_to_local_playlist(id, &song) {
                    Ok(true) => {
                        self.status = format!("Added \"{song_title}\" to {title}");
                        self.reload_if_open(&LastPlaylist::Local {
                            id,
                            title: title.clone(),
                        });
                        if self.library_cat_idx == 0 {
                            self.fetch_library(LibraryCategory::Playlists);
                        }
                    }
                    Ok(false) => {
                        self.status = format!("\"{song_title}\" is already in {title}");
                    }
                    Err(e) => self.status = format!("Add failed: {e}"),
                }
            }
            LastPlaylist::Remote { id, title } => {
                self.status = format!("Adding \"{song_title}\" to {title}...");
                let it = self.it.clone();
                let clients = self.clients.clone();
                let tx = self.bg_tx.clone();
                tokio::spawn(async move {
                    let res = match clients.get(METADATA_CLIENT) {
                        Some(client) => it
                            .playlist_add(client, &id, &song.video_id, false)
                            .await
                            .map(|added| {
                                let message = if added {
                                    format!("Added \"{song_title}\" to {title}")
                                } else {
                                    format!("\"{song_title}\" is already in {title}")
                                };
                                PlaylistOpDone {
                                    message,
                                    reload: added.then(|| LastPlaylist::Remote { id, title }),
                                    refresh_library: added,
                                    pop_detail: false,
                                }
                            })
                            .map_err(|e| e.to_string()),
                        None => Err("No metadata client".to_owned()),
                    };
                    let _ = tx.send(BgEvent::PlaylistOp(res));
                });
            }
        }
    }

    pub fn remove_selected_playlist_track(&mut self) {
        let (src, vid, set_vid, title) = match self.detail_stack.last_mut() {
            Some(DetailPage::Playlist {
                source: Some(src),
                page,
                selected,
            }) => {
                if matches!(src, LastPlaylist::Remote { .. }) && !page.owned {
                    self.status = "Cannot edit a playlist you don't own".to_owned();
                    return;
                }
                let Some(track) = page.items.get(*selected).cloned() else {
                    return;
                };
                let Some(set_vid) = track.set_video_id.clone() else {
                    self.status = "Track has no playlist item id".to_owned();
                    return;
                };
                page.items.remove(*selected);
                if *selected >= page.items.len() && !page.items.is_empty() {
                    *selected = page.items.len() - 1;
                }
                (src.clone(), track.video_id, set_vid, track.title)
            }
            _ => return,
        };

        match src {
            LastPlaylist::Local { id, .. } => {
                let Ok(row_id) = set_vid.parse::<i64>() else {
                    self.status = "Invalid local track row id".to_owned();
                    return;
                };
                match crate::session::remove_track_from_local_playlist(id, row_id) {
                    Ok(()) => {
                        self.status = format!("Removed \"{title}\" from playlist");
                        if self.library_cat_idx == 0 {
                            self.fetch_library(LibraryCategory::Playlists);
                        }
                    }
                    Err(e) => self.status = format!("Remove failed: {e}"),
                }
            }
            LastPlaylist::Remote { id, title: pl_title } => {
                self.status = format!("Removing \"{title}\"...");
                let it = self.it.clone();
                let clients = self.clients.clone();
                let tx = self.bg_tx.clone();
                tokio::spawn(async move {
                    let res = match clients.get(METADATA_CLIENT) {
                        Some(client) => it
                            .playlist_remove(client, &id, &vid, &set_vid)
                            .await
                            .map(|_| PlaylistOpDone {
                                message: format!("Removed \"{title}\" from {pl_title}"),
                                reload: None,
                                refresh_library: true,
                                pop_detail: false,
                            })
                            .map_err(|e| e.to_string()),
                        None => Err("No metadata client".to_owned()),
                    };
                    let _ = tx.send(BgEvent::PlaylistOp(res));
                });
            }
        }
    }

    pub fn move_selected_playlist_track(&mut self, delta: isize) {
        let (src, moving_set_vid, before_set_vid) = match self.detail_stack.last_mut() {
            Some(DetailPage::Playlist {
                source: Some(src),
                page,
                selected,
            }) => {
                if matches!(src, LastPlaylist::Remote { .. }) && !page.owned {
                    self.status = "Cannot reorder a playlist you don't own".to_owned();
                    return;
                }
                let target_isize = *selected as isize + delta;
                if target_isize < 0 || target_isize >= page.items.len() as isize {
                    return;
                }
                let target = target_isize as usize;
                let Some(moving_set_vid) = page.items[*selected].set_video_id.clone() else {
                    self.status = "Track has no playlist item id".to_owned();
                    return;
                };
                let before_set_vid = if delta < 0 {
                    page.items[target].set_video_id.clone()
                } else {
                    page.items
                        .get(target + 1)
                        .and_then(|s| s.set_video_id.clone())
                };
                page.items.swap(*selected, target);
                *selected = target;
                (src.clone(), moving_set_vid, before_set_vid)
            }
            _ => return,
        };

        match src {
            LastPlaylist::Local { id, .. } => {
                let Ok(row_id) = moving_set_vid.parse::<i64>() else {
                    return;
                };
                let before_row = before_set_vid.and_then(|s| s.parse::<i64>().ok());
                match crate::session::move_local_playlist_track(id, row_id, before_row) {
                    Ok(()) => self.status = "Reordered playlist".to_owned(),
                    Err(e) => self.status = format!("Reorder failed: {e}"),
                }
            }
            LastPlaylist::Remote { id, .. } => {
                let it = self.it.clone();
                let clients = self.clients.clone();
                let tx = self.bg_tx.clone();
                tokio::spawn(async move {
                    let res = match clients.get(METADATA_CLIENT) {
                        Some(client) => it
                            .playlist_move(client, &id, &moving_set_vid, before_set_vid.as_deref())
                            .await
                            .map(|_| PlaylistOpDone {
                                message: "Reordered playlist".to_owned(),
                                reload: None,
                                refresh_library: false,
                                pop_detail: false,
                            })
                            .map_err(|e| e.to_string()),
                        None => Err("No metadata client".to_owned()),
                    };
                    let _ = tx.send(BgEvent::PlaylistOp(res));
                });
            }
        }
    }

    fn reload_if_open(&mut self, target: &LastPlaylist) {
        let is_open = match (self.detail_stack.last(), target) {
            (
                Some(DetailPage::Playlist {
                    source: Some(LastPlaylist::Local { id: a, .. }),
                    ..
                }),
                LastPlaylist::Local { id: b, .. },
            ) => a == b,
            (
                Some(DetailPage::Playlist {
                    source: Some(LastPlaylist::Remote { id: a, .. }),
                    ..
                }),
                LastPlaylist::Remote { id: b, .. },
            ) => a == b,
            _ => false,
        };
        if !is_open {
            return;
        }
        match target {
            LastPlaylist::Local { id, title } => self.open_local_playlist(*id, title),
            LastPlaylist::Remote { id, title } => self.open_remote_playlist(id, title),
        }
    }

    pub fn handle_player_event(&mut self, ev: PlayerEvent) {
        match ev {
            PlayerEvent::Position(pos) => {
                self.position_secs = pos;
                self.position_updated_at = Instant::now();
            }
            PlayerEvent::Duration(dur) => self.duration_secs = dur,
            PlayerEvent::Playing(playing) => {
                self.is_playing = playing;
                self.position_updated_at = Instant::now();
            }
            PlayerEvent::Paused(paused) => {
                self.is_paused = paused;
                self.position_updated_at = Instant::now();
            }
            PlayerEvent::TrackEnded => {
                if let Some(next_idx) = self.next_index() {
                    if self.preloaded_for_gen == Some(self.play_generation)
                        && Some(next_idx) != self.current_idx
                    {
                        // Gapless transition already happened in mpv!
                        self.current_idx = Some(next_idx);
                        self.play_generation = self.play_generation.wrapping_add(1);
                        self.preloaded_for_gen = None;
                        self.position_secs = 0.0;
                        self.position_updated_at = Instant::now();
                        self.lyrics_offset_ms = 0;
                        self.lyrics_scroll = 0;
                        if let Some(t) = self.current_track() {
                            self.status = format!("Playing: {} — {}", t.title, t.artists);
                        }
                        self.ensure_lyrics_for_current();
                        self.maybe_preload_next();
                        self.maybe_autoplay_radio(next_idx);
                    } else {
                        self.play_queue_index(next_idx);
                    }
                } else {
                    self.is_playing = false;
                    self.status = "Playback finished".to_owned();
                }
            }
            PlayerEvent::Looped => {
                self.position_secs = 0.0;
                self.position_updated_at = Instant::now();
            }
            PlayerEvent::TrackFailed(err) => {
                self.status = format!("Track failed: {err}");
                self.next_track();
            }
            PlayerEvent::AudioDeviceLost => {
                self.pause_for_output_unplug("Paused (audio device lost)");
            }
            PlayerEvent::Error(err) => {
                self.status = format!("Player error: {err}");
            }
            _ => {}
        }
    }

    fn pause_for_output_unplug(&mut self, reason: &str) {
        if self.is_playing || (!self.player.is_idle() && !self.player.is_paused()) {
            let _ = self.player.pause();
            self.is_paused = true;
            self.status = reason.to_owned();
        }
    }

    pub fn handle_bg_event(&mut self, ev: BgEvent) {
        match ev {
            BgEvent::SearchLoaded { query, result } => {
                self.loading = false;
                match result {
                    Ok(sr) => {
                        self.search_entries = flatten_search(sr);
                        self.search_idx = self
                            .search_entries
                            .iter()
                            .position(|e| matches!(e, SearchEntry::Item(_)))
                            .unwrap_or(0);
                        self.status = format!(
                            "Search \"{query}\": {} results",
                            self.search_entries
                                .iter()
                                .filter(|e| matches!(e, SearchEntry::Item(_)))
                                .count()
                        );
                    }
                    Err(e) => self.status = format!("Search error: {e}"),
                }
            }
            BgEvent::LibraryLoaded { category, result } => {
                self.loading = false;
                match result {
                    Ok(entries) => {
                        let count = entries.len();
                        self.library_entries = entries;
                        self.library_item_idx = 0;
                        self.status = format!("{}: {count} items", category.label());
                    }
                    Err(e) => self.status = format!("{} error: {e}", category.label()),
                }
            }
            BgEvent::AlbumLoaded { result } => {
                self.loading = false;
                match result {
                    Ok(page) => {
                        self.status = page
                            .title
                            .clone()
                            .unwrap_or_else(|| "Album loaded".to_owned());
                        self.detail_stack.push(DetailPage::Album { page, selected: 0 });
                    }
                    Err(e) => self.status = format!("Album error: {e}"),
                }
            }
            BgEvent::PlaylistLoaded { source, result } => {
                self.loading = false;
                match result {
                    Ok(page) => {
                        self.status = page
                            .title
                            .clone()
                            .unwrap_or_else(|| "Playlist loaded".to_owned());
                        let same_top = matches!(
                            (self.detail_stack.last(), &source),
                            (
                                Some(DetailPage::Playlist {
                                    source: Some(LastPlaylist::Local { id: a, .. }),
                                    ..
                                }),
                                Some(LastPlaylist::Local { id: b, .. })
                            ) if a == b
                        ) || matches!(
                            (self.detail_stack.last(), &source),
                            (
                                Some(DetailPage::Playlist {
                                    source: Some(LastPlaylist::Remote { id: a, .. }),
                                    ..
                                }),
                                Some(LastPlaylist::Remote { id: b, .. })
                            ) if a == b
                        );
                        if same_top {
                            if let Some(DetailPage::Playlist {
                                source: top_src,
                                page: top_page,
                                selected,
                            }) = self.detail_stack.last_mut()
                            {
                                *top_src = source;
                                let clamped = if page.items.is_empty() {
                                    0
                                } else {
                                    (*selected).min(page.items.len() - 1)
                                };
                                *top_page = page;
                                *selected = clamped;
                            }
                        } else {
                            self.detail_stack.push(DetailPage::Playlist {
                                source,
                                page,
                                selected: 0,
                            });
                        }
                    }
                    Err(e) => self.status = format!("Playlist error: {e}"),
                }
            }
            BgEvent::ArtistLoaded { result } => {
                self.loading = false;
                match result {
                    Ok(page) => {
                        self.status = page
                            .name
                            .clone()
                            .unwrap_or_else(|| "Artist loaded".to_owned());
                        self.detail_stack
                            .push(DetailPage::Artist { page, selected: 0 });
                    }
                    Err(e) => self.status = format!("Artist error: {e}"),
                }
            }
            BgEvent::RadioLoaded {
                queue_generation,
                result,
            } => {
                if queue_generation != self.queue_generation {
                    return;
                }
                self.radio_in_flight = false;
                match result {
                    Ok(items) => {
                        let current_vid = self.current_track().map(|t| t.video_id.clone());
                        let mut added = 0;
                        for item in items {
                            if Some(&item.video_id) != current_vid.as_ref()
                                && !self.queue.iter().any(|q| q.video_id == item.video_id)
                            {
                                self.queue.push(item);
                                added += 1;
                            }
                        }
                        if added > 0 {
                            self.status = format!("Radio added {added} tracks to queue");
                            self.maybe_preload_next();
                        } else if self.status.starts_with("Starting radio")
                            || self.status.starts_with("Fetching")
                        {
                            self.status = "Radio returned no new tracks".to_owned();
                        }
                    }
                    Err(e) => {
                        self.autoplay_fetched_len = None;
                        self.status = format!("Radio error: {e}");
                    }
                }
            }
            BgEvent::StreamResolved {
                generation,
                queue_index,
                result,
            } => {
                if generation != self.play_generation {
                    return;
                }
                match result {
                    Ok(stream) => {
                        if let Err(e) = self.player.load(
                            &stream.url,
                            &stream.headers,
                            stream.loudness_db,
                            None,
                            stream.live,
                        ) {
                            self.status = format!("mpv load error: {e}");
                            return;
                        }
                        let _ = self.player.play();
                        self.is_playing = true;
                        self.is_paused = false;
                        self.position_updated_at = Instant::now();
                        if let Some(t) = self.queue.get(queue_index) {
                            self.status = format!(
                                "Playing ({}): {} — {}",
                                stream.client, t.title, t.artists
                            );
                        }
                        self.maybe_preload_next();
                    }
                    Err(e) => {
                        self.status = format!("Resolve failed: {e}");
                    }
                }
            }
            BgEvent::NextPreloaded { generation, result } => {
                if generation != self.play_generation {
                    return;
                }
                if let Ok(stream) = result {
                    let _ = self.player.enqueue(&stream.url);
                }
            }
            BgEvent::PlaylistOp(res) => match res {
                Ok(done) => {
                    self.status = done.message;
                    if done.pop_detail {
                        self.detail_stack.pop();
                    }
                    if done.refresh_library && self.library_cat_idx == 0 {
                        self.fetch_library(LibraryCategory::Playlists);
                    }
                    if let Some(pl) = done.reload {
                        self.reload_if_open(&pl);
                    }
                }
                Err(e) => {
                    self.status = format!("Playlist error: {e}");
                }
            },
            BgEvent::PickerPlaylistsLoaded(remote) => {
                if let Some(Modal::PlaylistPicker {
                    playlists, loading, ..
                }) = &mut self.modal
                {
                    *loading = false;
                    for item in remote {
                        let dup = playlists.iter().any(|existing| match (existing, &item) {
                            (
                                LastPlaylist::Remote { id: a, .. },
                                LastPlaylist::Remote { id: b, .. },
                            ) => a == b,
                            _ => false,
                        });
                        if !dup {
                            playlists.push(item);
                        }
                    }
                }
            }
            BgEvent::AudioOutputUnplugged => {
                self.pause_for_output_unplug("Paused (earphones unplugged)");
            }
            BgEvent::UpdateNotice(notice) => {
                self.status = match &notice {
                    UpdateNotice::AutoApplied { version } => {
                        format!("Auto-updated to v{version} — press 'U' to restart now")
                    }
                    UpdateNotice::NeedsElevation { version } => {
                        if cfg!(windows) {
                            format!(
                                "Update v{version} available — run as Admin: limusic-tui --update"
                            )
                        } else {
                            format!("Update v{version} available — run: sudo limusic-tui --update")
                        }
                    }
                    UpdateNotice::ManualAvailable { version } => {
                        format!("Update v{version} available — press 'U' to update")
                    }
                    UpdateNotice::SourceAvailable { short_sha } => {
                        format!("Update available ({short_sha}) — press 'U' to update")
                    }
                };
                self.update_notice = Some(notice);
            }
            BgEvent::ManualUpdateCheck(res) => match res {
                Ok(None) => {
                    self.status = format!("Already up to date ({})", updater::version_banner());
                }
                Ok(Some(AvailableUpdate::Release {
                    version,
                    asset_url: Some(url),
                    sha256,
                    sha256_url,
                })) => {
                    self.status = format!("Downloading v{version}...");
                    let tx = self.bg_tx.clone();
                    tokio::spawn(async move {
                        let ev = match updater::apply_release_update(
                            &url,
                            sha256.as_deref(),
                            sha256_url.as_deref(),
                        )
                        .await
                        {
                            Ok(()) => BgEvent::UpdateNotice(UpdateNotice::AutoApplied { version }),
                            Err(e) => BgEvent::ManualUpdateCheck(Err(e)),
                        };
                        let _ = tx.send(ev);
                    });
                }
                Ok(Some(AvailableUpdate::Release { version, .. })) => {
                    self.update_notice = Some(UpdateNotice::ManualAvailable {
                        version: version.clone(),
                    });
                    self.status = format!("Update v{version} ready — press 'U' again to update via cargo");
                }
                Ok(Some(AvailableUpdate::SourceCommit { sha })) => {
                    let short_sha = sha[..sha.len().min(7)].to_owned();
                    self.update_notice = Some(UpdateNotice::SourceAvailable {
                        short_sha: short_sha.clone(),
                    });
                    self.status = format!("New commit ({short_sha}) — press 'U' again to update via cargo");
                }
                Err(e) => {
                    self.status = format!("Update check failed: {e}");
                }
            },
            BgEvent::LyricsLoaded { video_id, data } => {
                self.lyrics_cache.insert(video_id.clone(), data.clone());
                if self.lyrics_video_id.as_deref() == Some(video_id.as_str()) {
                    self.lyrics_state = LyricsState::Loaded(data);
                    self.lyrics_scroll = 0;
                }
            }
        }
    }

    pub fn trigger_update_action(&mut self) {
        match self.update_notice.clone() {
            Some(UpdateNotice::AutoApplied { .. }) => {
                self.exit_action = Some(ExitAction::Restart);
                self.should_quit = true;
            }
            Some(UpdateNotice::NeedsElevation { version }) => {
                self.status = if cfg!(windows) {
                    format!("Update v{version} needs Admin — run: limusic-tui --update")
                } else {
                    format!("Update v{version} needs root — run: sudo limusic-tui --update")
                };
            }
            Some(UpdateNotice::ManualAvailable { .. })
            | Some(UpdateNotice::SourceAvailable { .. }) => {
                self.exit_action = Some(ExitAction::CargoUpdateAndRestart);
                self.should_quit = true;
            }
            None => {
                self.status = "Checking for updates...".to_owned();
                let tx = self.bg_tx.clone();
                tokio::spawn(async move {
                    let res = updater::check_for_update().await;
                    let _ = tx.send(BgEvent::ManualUpdateCheck(res));
                });
            }
        }
    }

    pub fn on_anim_tick(&mut self) {
        self.anim_tick = self.anim_tick.wrapping_add(1);
        #[cfg(not(target_os = "linux"))]
        if self.anim_tick % 8 == 0 {
            if let Some(json) = self.player.audio_device_list_json() {
                if self.mpv_device_monitor.observe_json(&json) {
                    self.pause_for_output_unplug("Paused (earphones unplugged)");
                }
            }
        }
    }
}

fn should_autoplay_radio(
    autoplay: bool,
    repeat: RepeatMode,
    queue_len: usize,
    index: usize,
    autoplay_fetched_len: Option<usize>,
    radio_in_flight: bool,
) -> bool {
    if !autoplay || repeat != RepeatMode::Off || queue_len == 0 || radio_in_flight {
        return false;
    }
    if autoplay_fetched_len == Some(queue_len) {
        return false;
    }
    let remaining = queue_len.saturating_sub(index + 1);
    let past_80_pct = (index + 1) * 5 >= queue_len * 4;
    remaining <= 2 || past_80_pct
}

/// Fetch a song's radio mix (`RDAMVM{video_id}`), escalating through a bare `/next`'s
/// `automixPreviewVideoRenderer` playlist if YouTube answers with only the seed song.
async fn fetch_radio_tracks(
    it: &InnerTube,
    client: &YouTubeClient,
    video_id: &str,
) -> Result<Vec<SongItem>, String> {
    let radio_id = format!("RDAMVM{video_id}");
    let first = it
        .next(client, Some(video_id), Some(&radio_id))
        .await
        .map_err(|e| e.to_string())?;
    if first.items.len() > 1 {
        return Ok(first.items);
    }

    let bare = it
        .next(client, Some(video_id), None)
        .await
        .map_err(|e| e.to_string())?;
    if let Some(mix) = bare.automix_playlist_id.as_deref() {
        let page = it
            .next(client, Some(video_id), Some(mix))
            .await
            .map_err(|e| e.to_string())?;
        if page.items.len() > 1 {
            return Ok(page.items);
        }
    }
    if bare.items.len() > 1 {
        return Ok(bare.items);
    }
    Err("YouTube has no radio for this.".to_owned())
}

pub fn browse_item_to_song(item: &BrowseItem) -> SongItem {
    SongItem {
        video_id: item.id.clone(),
        title: item.title.clone(),
        artists: item.subtitle.clone().unwrap_or_default(),
        album_id: item.album_id.clone(),
        duration: item.duration.clone(),
        thumbnail: item.thumbnail.clone(),
        artist_runs: item.artist_runs.clone(),
        play_count: item.play_count.clone(),
        ..Default::default()
    }
}

fn flatten_search(sr: SearchResults) -> Vec<SearchEntry> {
    let mut out = Vec::new();
    let sections = [
        ("Top Results", sr.top),
        ("Songs", sr.songs),
        ("Albums", sr.albums),
        ("Artists", sr.artists),
        ("Playlists", sr.playlists),
    ];
    for (label, items) in sections {
        if !items.is_empty() {
            out.push(SearchEntry::Header(label));
            for item in items {
                out.push(SearchEntry::Item(item));
            }
        }
    }
    out
}

fn flatten_history(groups: Vec<HistoryGroup>) -> Vec<LibraryEntry> {
    let mut out = Vec::new();
    for g in groups {
        if !g.items.is_empty() {
            out.push(LibraryEntry::Header(g.title));
            for item in g.items {
                out.push(LibraryEntry::Song(item));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeat_mode_cycles() {
        assert_eq!(RepeatMode::Off.next(), RepeatMode::All);
        assert_eq!(RepeatMode::All.next(), RepeatMode::One);
        assert_eq!(RepeatMode::One.next(), RepeatMode::Off);
    }

    #[test]
    fn browse_item_converts_to_song() {
        let item = BrowseItem {
            kind: "song",
            id: "abc123".into(),
            title: "Test Song".into(),
            subtitle: Some("Test Artist".into()),
            thumbnail: None,
            duration: Some("3:20".into()),
            album_id: None,
            artist_runs: vec![],
            play_count: None,
            is_video: false,
            is_upload: false,
            explicit: false,
        };
        let song = browse_item_to_song(&item);
        assert_eq!(song.video_id, "abc123");
        assert_eq!(song.title, "Test Song");
        assert_eq!(song.artists, "Test Artist");
        assert_eq!(song.duration.as_deref(), Some("3:20"));
    }

    #[test]
    fn autoplay_triggers_at_80_percent_and_last_two() {
        // 10-track playlist: 70% (index 6) does not trigger; 80% (index 7) does.
        assert!(!should_autoplay_radio(true, RepeatMode::Off, 10, 6, None, false));
        assert!(should_autoplay_radio(true, RepeatMode::Off, 10, 7, None, false));
        // 20-track playlist: 75% (index 14) does not; 80% (index 15) does.
        assert!(!should_autoplay_radio(true, RepeatMode::Off, 20, 14, None, false));
        assert!(should_autoplay_radio(true, RepeatMode::Off, 20, 15, None, false));
        // Short 3-track playlist: index 0 has 2 remaining, triggers immediately.
        assert!(should_autoplay_radio(true, RepeatMode::Off, 3, 0, None, false));
    }

    #[test]
    fn autoplay_respects_guards() {
        assert!(!should_autoplay_radio(false, RepeatMode::Off, 10, 8, None, false));
        assert!(!should_autoplay_radio(true, RepeatMode::All, 10, 8, None, false));
        assert!(!should_autoplay_radio(true, RepeatMode::One, 10, 8, None, false));
        assert!(!should_autoplay_radio(true, RepeatMode::Off, 0, 0, None, false));
        assert!(!should_autoplay_radio(true, RepeatMode::Off, 10, 8, Some(10), false));
        assert!(!should_autoplay_radio(true, RepeatMode::Off, 10, 8, None, true));
        // Once queue grows to 30, old fetched_len=10 does not block next fetch at 80%.
        assert!(should_autoplay_radio(true, RepeatMode::Off, 30, 23, Some(10), false));
    }
}
