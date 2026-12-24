mod app;
mod audio_watch;
mod lyrics;
mod resolver;
mod session;
mod ui;
mod updater;

use std::io;
use std::sync::Arc;

use anyhow::Result;
use crossterm::{
    event::{Event, EventStream, KeyCode, KeyEvent, KeyModifiers},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use futures_util::StreamExt;
use innertube::{Clients, InnerTube};
use player::Player;
use ratatui::{backend::CrosstermBackend, Terminal};
use tokio::sync::mpsc;

use app::{
    browse_item_to_song, App, BgEvent, DetailPage, ExitAction, InputMode, LibraryCategory,
    LibraryEntry, Modal, PromptAction, SearchEntry, Tab,
};
use resolver::StreamResolver;

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("{}", updater::version_banner());
        return Ok(());
    }
    if args.iter().any(|a| a == "--update" || a == "update") {
        return updater::run_cli_update().await;
    }
    let diag = args.iter().any(|a| a == "--diag");
    let no_auto_update = args.iter().any(|a| a == "--no-auto-update");
    let loaded = session::load_session();
    let it = InnerTube::new(loaded.session, None)?;
    if it.visitor_data().is_none() {
        if let Ok(vd) = it.fetch_visitor_data().await {
            it.set_visitor_data(Some(vd));
        }
    }

    let clients = Arc::new(Clients::bundled());
    let resolver = StreamResolver::new(it.clone(), clients.clone());

    if diag {
        return run_diag(it, clients, resolver, loaded.source).await;
    }

    let cache_dir = dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("limusic-tui");
    std::fs::create_dir_all(&cache_dir).ok();
    let mut player = Player::new(cache_dir.to_string_lossy().as_ref())
        .map_err(|e| anyhow::anyhow!("mpv init failed: {e}"))?;
    let mut player_events = player
        .take_events()
        .expect("player events channel available");

    let (bg_tx, mut bg_rx) = mpsc::unbounded_channel::<BgEvent>();
    audio_watch::spawn(bg_tx.clone());
    updater::spawn_startup_check(bg_tx.clone(), no_auto_update);

    let auth_label = if it.is_logged_in() {
        format!("signed in: {}", loaded.source)
    } else {
        "anonymous".to_owned()
    };

    let mut app = App::new(it, clients, resolver, player, bg_tx, auth_label);
    let cat = LibraryCategory::ALL[app.library_cat_idx];
    app.fetch_library(cat);
    if let Some(last) = session::load_last_playlist() {
        match last {
            session::LastPlaylist::Remote { id, title } => {
                app.open_remote_playlist(&id, &title);
            }
            session::LastPlaylist::Local { id, title } => {
                app.open_local_playlist(id, &title);
            }
        }
    }

    // Terminal setup with panic hook so raw mode is always restored.
    let orig_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
        orig_hook(info);
    }));

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut term_events = EventStream::new();
    let mut anim_interval = tokio::time::interval(std::time::Duration::from_millis(60));
    anim_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    while !app.should_quit {
        terminal.draw(|f| ui::draw(f, &app))?;

        tokio::select! {
            Some(Ok(ev)) = term_events.next() => {
                if let Event::Key(key) = ev {
                    handle_key(&mut app, key);
                }
            }
            Some(pev) = player_events.recv() => {
                app.handle_player_event(pev);
            }
            Some(bev) = bg_rx.recv() => {
                app.handle_bg_event(bev);
            }
            _ = anim_interval.tick() => {
                app.on_anim_tick();
            }
        }
    }

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;

    let exit_action = app.exit_action;
    drop(app);

    if let Some(action) = exit_action {
        match action {
            ExitAction::CargoUpdateAndRestart => {
                updater::run_cargo_install_update()?;
                updater::restart_into_current_exe()?;
            }
            ExitAction::Restart => {
                updater::restart_into_current_exe()?;
            }
        }
    }

    Ok(())
}

async fn run_diag(
    it: InnerTube,
    clients: Arc<Clients>,
    resolver: StreamResolver,
    source: &str,
) -> Result<()> {
    println!("Session source: {source}");
    println!("Logged in: {}", it.is_logged_in());
    println!("Has data_sync_id: {}", it.data_sync_id().is_some());
    println!("Has visitor_data: {}", it.visitor_data().is_some());

    let local_pls = session::load_local_playlists();
    println!("local_playlists count: {}", local_pls.len());
    for p in &local_pls {
        println!("  local playlist: id={} title={} ({} tracks)", p.id, p.title, p.count);
        if let Ok((t, tracks)) = session::load_local_playlist_tracks(p.id) {
            println!("    loaded '{t}': {} tracks", tracks.len());
        }
    }

    let client = clients.get(innertube::METADATA_CLIENT).unwrap();
    match it.library_playlists(client).await {
        Ok(pls) => {
            println!("library_playlists count: {}", pls.len());
            for p in pls.iter().take(5) {
                println!("  playlist: id={} kind={} title={}", p.id, p.kind, p.title);
            }
            if let Some(first) = pls.first() {
                match it.playlist(client, &first.id, None).await {
                    Ok(page) => {
                        println!(
                            "first playlist '{}' items: {}",
                            page.title.as_deref().unwrap_or("?"),
                            page.items.len()
                        );
                    }
                    Err(e) => println!("first playlist error: {e}"),
                }
            }
        }
        Err(e) => println!("library_playlists error: {e}"),
    }

    // Try resolving and loading a track in mpv
    let test_vid = match it.search_songs(client, "daft punk around the world", false).await {
        Ok(sr) => sr.items.first().map(|s| (s.video_id.clone(), s.title.clone())),
        Err(e) => {
            println!("search_songs error: {e}");
            None
        }
    };
    if let Some((vid, title)) = test_vid {
        println!("Testing stream resolve for {vid} ({title})...");
        match resolver.resolve(&vid).await {
            Ok(stream) => {
                println!(
                    "Resolved via {}: url_len={}, live={}, loudness={:?}",
                    stream.client,
                    stream.url.len(),
                    stream.live,
                    stream.loudness_db
                );
                let cache_dir = std::env::temp_dir().join("limusic-tui-diag");
                std::fs::create_dir_all(&cache_dir).ok();
                let mut player = Player::new(cache_dir.to_string_lossy().as_ref())
                    .map_err(|e| anyhow::anyhow!("mpv init failed: {e}"))?;
                let mut evs = player.take_events().unwrap();
                player
                    .load(&stream.url, &stream.headers, stream.loudness_db, None, stream.live)
                    .map_err(|e| anyhow::anyhow!("mpv load failed: {e}"))?;
                player.play().map_err(|e| anyhow::anyhow!("mpv play failed: {e}"))?;
                println!("Waiting 3s for mpv events...");
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
                while tokio::time::Instant::now() < deadline {
                    match tokio::time::timeout(std::time::Duration::from_millis(500), evs.recv()).await {
                        Ok(Some(ev)) => println!("  mpv event: {ev:?}"),
                        _ => {}
                    }
                }
            }
            Err(e) => println!("Resolve error: {e}"),
        }
    }

    Ok(())
}

fn handle_key(app: &mut App, key: KeyEvent) {
    // Ctrl-c always quits cleanly.
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        app.should_quit = true;
        return;
    }

    if app.show_help {
        match key.code {
            KeyCode::Char('?') | KeyCode::Esc | KeyCode::Char('q') => {
                app.show_help = false;
            }
            _ => {}
        }
        return;
    }

    if app.modal.is_some() {
        handle_modal_key(app, key);
        return;
    }

    if app.input_mode == InputMode::Search {
        match key.code {
            KeyCode::Esc => {
                app.input_mode = InputMode::Normal;
            }
            KeyCode::Enter => {
                app.input_mode = InputMode::Normal;
                app.submit_search();
            }
            KeyCode::Backspace => {
                app.search_query.pop();
            }
            KeyCode::Char(c) => {
                app.search_query.push(c);
            }
            _ => {}
        }
        return;
    }

    // Global Normal-mode keys
    match key.code {
        KeyCode::Char('q') => {
            app.should_quit = true;
            return;
        }
        KeyCode::Char('?') => {
            app.show_help = true;
            return;
        }
        KeyCode::Char('1') => {
            app.detail_stack.clear();
            app.tab = Tab::Library;
            if app.library_entries.is_empty() && !app.loading {
                let cat = LibraryCategory::ALL[app.library_cat_idx];
                app.fetch_library(cat);
            }
            return;
        }
        KeyCode::Char('2') => {
            app.detail_stack.clear();
            app.tab = Tab::Search;
            return;
        }
        KeyCode::Char('3') => {
            app.detail_stack.clear();
            app.tab = Tab::Queue;
            return;
        }
        KeyCode::Char('4') | KeyCode::Char('L') => {
            app.detail_stack.clear();
            app.tab = Tab::Lyrics;
            app.ensure_lyrics_for_current();
            return;
        }
        KeyCode::Char('v') => {
            app.toggle_kitty();
            return;
        }
        KeyCode::Char('/') => {
            app.detail_stack.clear();
            app.tab = Tab::Search;
            app.input_mode = InputMode::Search;
            return;
        }
        KeyCode::Char(' ') => {
            let _ = app.player.toggle();
            return;
        }
        KeyCode::Char('n') | KeyCode::Char('>') => {
            app.next_track();
            return;
        }
        KeyCode::Char('N') | KeyCode::Char('<') => {
            app.prev_track();
            return;
        }
        KeyCode::Char('[') | KeyCode::Left => {
            app.seek_relative(-5.0);
            return;
        }
        KeyCode::Char(']') | KeyCode::Right => {
            app.seek_relative(5.0);
            return;
        }
        KeyCode::Char('-') | KeyCode::Char('_') => {
            app.adjust_volume(-5);
            return;
        }
        KeyCode::Char('+') | KeyCode::Char('=') => {
            app.adjust_volume(5);
            return;
        }
        KeyCode::Char('s') => {
            app.toggle_shuffle();
            return;
        }
        KeyCode::Char('r') => {
            app.cycle_repeat();
            return;
        }
        KeyCode::Char('x') => {
            app.toggle_autoplay();
            return;
        }
        KeyCode::Char('U') => {
            app.trigger_update_action();
            return;
        }
        KeyCode::Char(',') => {
            app.nudge_lyrics_offset(-250);
            return;
        }
        KeyCode::Char('.') => {
            app.nudge_lyrics_offset(250);
            return;
        }
        _ => {}
    }

    // Detail view navigation
    if !app.detail_stack.is_empty() {
        handle_detail_key(app, key);
        return;
    }

    match app.tab {
        Tab::Library => handle_library_key(app, key),
        Tab::Search => handle_search_key(app, key),
        Tab::Queue => handle_queue_key(app, key),
        Tab::Lyrics => handle_lyrics_key(app, key),
    }
}

fn handle_lyrics_key(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Char('j') | KeyCode::Down => {
            app.lyrics_scroll = app.lyrics_scroll.saturating_add(1);
        }
        KeyCode::Char('k') | KeyCode::Up => {
            app.lyrics_scroll = app.lyrics_scroll.saturating_sub(1);
        }
        KeyCode::Char('g') => {
            app.lyrics_scroll = 0;
        }
        KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.lyrics_scroll = app.lyrics_scroll.saturating_add(8);
        }
        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.lyrics_scroll = app.lyrics_scroll.saturating_sub(8);
        }
        _ => {}
    }
}

fn handle_search_key(app: &mut App, key: KeyEvent) {
    let len = app.search_entries.len();
    match key.code {
        KeyCode::Char('j') | KeyCode::Down if len > 0 => {
            app.search_idx = (app.search_idx + 1).min(len - 1);
        }
        KeyCode::Char('k') | KeyCode::Up => {
            app.search_idx = app.search_idx.saturating_sub(1);
        }
        KeyCode::Char('g') => {
            app.search_idx = 0;
        }
        KeyCode::Char('G') if len > 0 => {
            app.search_idx = len - 1;
        }
        KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) && len > 0 => {
            app.search_idx = (app.search_idx + 10).min(len - 1);
        }
        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.search_idx = app.search_idx.saturating_sub(10);
        }
        KeyCode::Enter => {
            if let Some(SearchEntry::Item(item)) = app.search_entries.get(app.search_idx).cloned() {
                app.open_browse_item(&item);
            }
        }
        KeyCode::Char('a') => {
            if let Some(SearchEntry::Item(item)) = app.search_entries.get(app.search_idx).cloned() {
                if item.kind == "song" {
                    app.append_to_queue(browse_item_to_song(&item));
                }
            }
        }
        KeyCode::Char('A') => {
            if let Some(SearchEntry::Item(item)) = app.search_entries.get(app.search_idx).cloned() {
                if item.kind == "song" {
                    app.play_next_in_queue(browse_item_to_song(&item));
                }
            }
        }
        KeyCode::Char('R') => {
            if let Some(SearchEntry::Item(item)) = app.search_entries.get(app.search_idx).cloned() {
                if item.kind == "song" {
                    app.start_radio(browse_item_to_song(&item));
                }
            }
        }
        KeyCode::Char('P') => {
            if let Some(SearchEntry::Item(item)) = app.search_entries.get(app.search_idx).cloned() {
                if item.kind == "song" {
                    app.open_playlist_picker(browse_item_to_song(&item));
                }
            }
        }
        _ => {}
    }
}

fn handle_library_key(app: &mut App, key: KeyEvent) {
    let cat_len = LibraryCategory::ALL.len();
    let item_len = app.library_entries.len();

    match key.code {
        KeyCode::Char('h') => app.library_focus_cats = true,
        KeyCode::Char('l') | KeyCode::Tab => app.library_focus_cats = false,
        KeyCode::Char('j') | KeyCode::Down => {
            if app.library_focus_cats {
                app.library_cat_idx = (app.library_cat_idx + 1).min(cat_len - 1);
                let cat = LibraryCategory::ALL[app.library_cat_idx];
                app.fetch_library(cat);
            } else if item_len > 0 {
                app.library_item_idx = (app.library_item_idx + 1).min(item_len - 1);
            }
        }
        KeyCode::Char('k') | KeyCode::Up => {
            if app.library_focus_cats {
                app.library_cat_idx = app.library_cat_idx.saturating_sub(1);
                let cat = LibraryCategory::ALL[app.library_cat_idx];
                app.fetch_library(cat);
            } else {
                app.library_item_idx = app.library_item_idx.saturating_sub(1);
            }
        }
        KeyCode::Char('g') if !app.library_focus_cats => app.library_item_idx = 0,
        KeyCode::Char('G') if !app.library_focus_cats && item_len > 0 => {
            app.library_item_idx = item_len - 1;
        }
        KeyCode::Char('d')
            if key.modifiers.contains(KeyModifiers::CONTROL)
                && !app.library_focus_cats
                && item_len > 0 =>
        {
            app.library_item_idx = (app.library_item_idx + 10).min(item_len - 1);
        }
        KeyCode::Char('u')
            if key.modifiers.contains(KeyModifiers::CONTROL) && !app.library_focus_cats =>
        {
            app.library_item_idx = app.library_item_idx.saturating_sub(10);
        }
        KeyCode::Enter => {
            if app.library_focus_cats {
                app.library_focus_cats = false;
                let cat = LibraryCategory::ALL[app.library_cat_idx];
                app.fetch_library(cat);
                return;
            }
            match app.library_entries.get(app.library_item_idx).cloned() {
                Some(LibraryEntry::Browse(item)) => app.open_browse_item(&item),
                Some(LibraryEntry::LocalPlaylist { id, title, .. }) => {
                    app.open_local_playlist(id, &title);
                }
                Some(LibraryEntry::Song(song)) => app.play_single_song(song),
                _ => {}
            }
        }
        KeyCode::Char('a') if !app.library_focus_cats => {
            match app.library_entries.get(app.library_item_idx).cloned() {
                Some(LibraryEntry::Browse(item)) if item.kind == "song" => {
                    app.append_to_queue(browse_item_to_song(&item));
                }
                Some(LibraryEntry::Song(song)) => app.append_to_queue(song),
                _ => {}
            }
        }
        KeyCode::Char('R') if !app.library_focus_cats => {
            match app.library_entries.get(app.library_item_idx).cloned() {
                Some(LibraryEntry::Browse(item)) if item.kind == "song" => {
                    app.start_radio(browse_item_to_song(&item));
                }
                Some(LibraryEntry::Song(song)) => app.start_radio(song),
                _ => {}
            }
        }
        KeyCode::Char('P') if !app.library_focus_cats => {
            match app.library_entries.get(app.library_item_idx).cloned() {
                Some(LibraryEntry::Browse(item)) if item.kind == "song" => {
                    app.open_playlist_picker(browse_item_to_song(&item));
                }
                Some(LibraryEntry::Song(song)) => app.open_playlist_picker(song),
                _ => {}
            }
        }
        KeyCode::Char('c') => {
            app.start_create_playlist();
        }
        KeyCode::Char('e') if !app.library_focus_cats => {
            match app.library_entries.get(app.library_item_idx).cloned() {
                Some(LibraryEntry::LocalPlaylist { id, title, .. }) => {
                    app.open_rename_playlist(session::LastPlaylist::Local { id, title });
                }
                Some(LibraryEntry::Browse(item)) if item.kind == "playlist" => {
                    app.open_rename_playlist(session::LastPlaylist::Remote {
                        id: item.id,
                        title: item.title,
                    });
                }
                _ => {}
            }
        }
        KeyCode::Char('d')
            if !app.library_focus_cats && !key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            match app.library_entries.get(app.library_item_idx).cloned() {
                Some(LibraryEntry::LocalPlaylist { id, title, .. }) => {
                    app.open_delete_playlist(session::LastPlaylist::Local { id, title });
                }
                Some(LibraryEntry::Browse(item)) if item.kind == "playlist" => {
                    app.open_delete_playlist(session::LastPlaylist::Remote {
                        id: item.id,
                        title: item.title,
                    });
                }
                _ => {}
            }
        }
        _ => {}
    }
}

fn handle_queue_key(app: &mut App, key: KeyEvent) {
    let len = app.queue.len();
    match key.code {
        KeyCode::Char('j') | KeyCode::Down if len > 0 => {
            app.queue_cursor = (app.queue_cursor + 1).min(len - 1);
        }
        KeyCode::Char('k') | KeyCode::Up => {
            app.queue_cursor = app.queue_cursor.saturating_sub(1);
        }
        KeyCode::Char('g') => app.queue_cursor = 0,
        KeyCode::Char('G') if len > 0 => app.queue_cursor = len - 1,
        KeyCode::Enter if len > 0 => {
            app.play_queue_index(app.queue_cursor);
        }
        KeyCode::Char('d') if len > 0 => {
            let idx = app.queue_cursor;
            app.queue.remove(idx);
            app.autoplay_fetched_len = None;
            if let Some(cur) = app.current_idx {
                if idx < cur {
                    let new_cur = cur - 1;
                    app.current_idx = Some(new_cur);
                    app.maybe_autoplay_radio(new_cur);
                } else if idx == cur {
                    if app.queue.is_empty() {
                        app.current_idx = None;
                        let _ = app.player.stop();
                    } else {
                        let next = idx.min(app.queue.len() - 1);
                        app.play_queue_index(next);
                    }
                } else {
                    app.maybe_autoplay_radio(cur);
                }
            }
            if app.queue_cursor >= app.queue.len() && !app.queue.is_empty() {
                app.queue_cursor = app.queue.len() - 1;
            }
        }
        KeyCode::Char('c') => {
            app.clear_queue();
        }
        KeyCode::Char('R') => {
            if let Some(vid) = app
                .current_track()
                .or_else(|| app.queue.get(app.queue_cursor))
                .map(|t| t.video_id.clone())
            {
                app.status = "Fetching YouTube Music radio...".to_owned();
                app.fetch_radio(&vid);
            }
        }
        KeyCode::Char('P') if len > 0 => {
            if let Some(song) = app.queue.get(app.queue_cursor).cloned() {
                app.open_playlist_picker(song);
            }
        }
        _ => {}
    }
}

fn handle_detail_key(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Esc | KeyCode::Backspace | KeyCode::Char('h') => {
            app.detail_stack.pop();
            return;
        }
        _ => {}
    }

    let Some(detail) = app.detail_stack.last_mut() else {
        return;
    };
    let len = detail.len();
    let cur = detail.selected();

    match key.code {
        KeyCode::Char('j') | KeyCode::Down if len > 0 => detail.set_selected(cur + 1),
        KeyCode::Char('k') | KeyCode::Up => detail.set_selected(cur.saturating_sub(1)),
        KeyCode::Char('g') => detail.set_selected(0),
        KeyCode::Char('G') if len > 0 => detail.set_selected(len - 1),
        KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) && len > 0 => {
            detail.set_selected(cur + 10);
        }
        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            detail.set_selected(cur.saturating_sub(10));
        }
        KeyCode::Char('p') => {
            let tracks = match detail {
                DetailPage::Album { page, .. } => Some((None, page.items.clone())),
                DetailPage::Playlist { source, page, .. } => {
                    Some((source.clone(), page.items.clone()))
                }
                DetailPage::Artist { page, .. } => Some((None, page.top_songs.clone())),
            };
            if let Some((source, tracks)) = tracks {
                if let Some(src) = source {
                    session::save_last_playlist(&src);
                }
                app.play_tracks_at(tracks, 0);
            }
        }
        KeyCode::Enter => {
            let detail_clone = detail.clone();
            match detail_clone {
                DetailPage::Album { page, selected, .. } => {
                    app.play_tracks_at(page.items, selected);
                }
                DetailPage::Playlist {
                    source,
                    page,
                    selected,
                    ..
                } => {
                    if let Some(src) = source {
                        session::save_last_playlist(&src);
                    }
                    app.play_tracks_at(page.items, selected);
                }
                DetailPage::Artist { page, selected, .. } => {
                    if selected < page.top_songs.len() {
                        app.play_tracks_at(page.top_songs, selected);
                    } else {
                        let mut idx = selected - page.top_songs.len();
                        for sec in &page.sections {
                            if idx == 0 {
                                break; // header row
                            }
                            idx -= 1;
                            if idx < sec.items.len() {
                                app.open_browse_item(&sec.items[idx]);
                                break;
                            }
                            idx -= sec.items.len();
                        }
                    }
                }
            }
        }
        KeyCode::Char('a') => {
            let song = match detail {
                DetailPage::Album { page, selected, .. } => page.items.get(*selected).cloned(),
                DetailPage::Playlist { page, selected, .. } => page.items.get(*selected).cloned(),
                DetailPage::Artist { page, selected, .. } => page.top_songs.get(*selected).cloned(),
            };
            if let Some(song) = song {
                app.append_to_queue(song);
            }
        }
        KeyCode::Char('R') => {
            let song = match detail {
                DetailPage::Album { page, selected, .. } => page.items.get(*selected).cloned(),
                DetailPage::Playlist { page, selected, .. } => page.items.get(*selected).cloned(),
                DetailPage::Artist { page, selected, .. } => page.top_songs.get(*selected).cloned(),
            };
            if let Some(song) = song {
                app.start_radio(song);
            }
        }
        KeyCode::Char('P') => {
            let song = match detail {
                DetailPage::Album { page, selected, .. } => page.items.get(*selected).cloned(),
                DetailPage::Playlist { page, selected, .. } => page.items.get(*selected).cloned(),
                DetailPage::Artist { page, selected, .. } => page.top_songs.get(*selected).cloned(),
            };
            if let Some(song) = song {
                app.open_playlist_picker(song);
            }
        }
        KeyCode::Char('d') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            if matches!(detail, DetailPage::Playlist { .. }) {
                app.remove_selected_playlist_track();
            }
        }
        KeyCode::Char('J') => {
            if matches!(detail, DetailPage::Playlist { .. }) {
                app.move_selected_playlist_track(1);
            }
        }
        KeyCode::Char('K') => {
            if matches!(detail, DetailPage::Playlist { .. }) {
                app.move_selected_playlist_track(-1);
            }
        }
        KeyCode::Char('e') => {
            if let DetailPage::Playlist {
                source: Some(src),
                page,
                ..
            } = detail
            {
                if matches!(src, session::LastPlaylist::Remote { .. }) && !page.owned {
                    app.status = "Cannot rename a playlist you don't own".to_owned();
                } else {
                    let src = src.clone();
                    app.open_rename_playlist(src);
                }
            }
        }
        _ => {}
    }
}

fn handle_modal_key(app: &mut App, key: KeyEvent) {
    let Some(modal) = app.modal.take() else {
        return;
    };
    match modal {
        Modal::CreatePlaylistTarget { mut selected } => match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {}
            KeyCode::Char('j') | KeyCode::Down => {
                selected = (selected + 1).min(1);
                app.modal = Some(Modal::CreatePlaylistTarget { selected });
            }
            KeyCode::Char('k') | KeyCode::Up => {
                selected = selected.saturating_sub(1);
                app.modal = Some(Modal::CreatePlaylistTarget { selected });
            }
            KeyCode::Enter => {
                let (title, action) = if selected == 0 {
                    ("New Local Playlist", PromptAction::CreateLocalPlaylist)
                } else {
                    ("New YouTube Playlist", PromptAction::CreateRemotePlaylist)
                };
                app.modal = Some(Modal::TextPrompt {
                    title: title.to_owned(),
                    buffer: String::new(),
                    action,
                });
            }
            _ => {
                app.modal = Some(Modal::CreatePlaylistTarget { selected });
            }
        },
        Modal::TextPrompt {
            title,
            mut buffer,
            action,
        } => match key.code {
            KeyCode::Esc => {}
            KeyCode::Enter => {
                app.execute_prompt(action, buffer);
            }
            KeyCode::Backspace => {
                buffer.pop();
                app.modal = Some(Modal::TextPrompt {
                    title,
                    buffer,
                    action,
                });
            }
            KeyCode::Char(c) => {
                buffer.push(c);
                app.modal = Some(Modal::TextPrompt {
                    title,
                    buffer,
                    action,
                });
            }
            _ => {
                app.modal = Some(Modal::TextPrompt {
                    title,
                    buffer,
                    action,
                });
            }
        },
        Modal::Confirm { message, action } => match key.code {
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {}
            KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                app.execute_confirm(action);
            }
            _ => {
                app.modal = Some(Modal::Confirm { message, action });
            }
        },
        Modal::PlaylistPicker {
            song,
            playlists,
            mut selected,
            loading,
        } => match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {}
            KeyCode::Char('j') | KeyCode::Down if !playlists.is_empty() => {
                selected = (selected + 1).min(playlists.len() - 1);
                app.modal = Some(Modal::PlaylistPicker {
                    song,
                    playlists,
                    selected,
                    loading,
                });
            }
            KeyCode::Char('k') | KeyCode::Up => {
                selected = selected.saturating_sub(1);
                app.modal = Some(Modal::PlaylistPicker {
                    song,
                    playlists,
                    selected,
                    loading,
                });
            }
            KeyCode::Enter if !playlists.is_empty() => {
                let idx = selected.min(playlists.len() - 1);
                let target = playlists[idx].clone();
                app.add_song_to_playlist(target, song);
            }
            _ => {
                app.modal = Some(Modal::PlaylistPicker {
                    song,
                    playlists,
                    selected,
                    loading,
                });
            }
        },
    }
}
