use ratatui::{
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Gauge, List, ListItem, ListState, Paragraph, Tabs, Wrap},
    Frame,
};

use crate::app::{
    App, DetailPage, InputMode, LibraryCategory, LibraryEntry, LyricsState, Modal, SearchEntry,
    Tab,
};
use crate::lyrics::{self, LyricWord, LyricsData};
use crate::session::LastPlaylist;
use crate::updater::UpdateNotice;

pub fn draw(f: &mut Frame, app: &App) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Top tab bar
            Constraint::Min(5),    // Main content
            Constraint::Length(4), // Bottom player bar
            Constraint::Length(1), // Status line
        ])
        .split(f.area());

    draw_header(f, app, chunks[0]);
    draw_main(f, app, chunks[1]);
    draw_player_bar(f, app, chunks[2]);
    draw_status_bar(f, app, chunks[3]);

    if app.show_help {
        draw_help_popup(f, f.area());
    }
    if let Some(modal) = &app.modal {
        draw_modal(f, modal, f.area());
    }
}

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let titles = vec!["[1] Library", "[2] Search", "[3] Queue", "[4] Lyrics"];
    let selected = match app.tab {
        Tab::Library => 0,
        Tab::Search => 1,
        Tab::Queue => 2,
        Tab::Lyrics => 3,
    };
    let update_badge = match &app.update_notice {
        Some(UpdateNotice::AutoApplied { version }) => {
            format!(" | [U: Restart v{version}]")
        }
        Some(UpdateNotice::NeedsElevation { version }) => {
            format!(" | [v{version}: sudo --update]")
        }
        Some(UpdateNotice::ManualAvailable { version }) => {
            format!(" | [U: Update v{version}]")
        }
        Some(UpdateNotice::SourceAvailable { short_sha }) => {
            format!(" | [U: Update {short_sha}]")
        }
        None => String::new(),
    };
    let tabs = Tabs::new(titles)
        .select(selected)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!(
                    " limusic-tui ({}) | ? Help{} ",
                    app.auth_label, update_badge
                )),
        )
        .style(Style::default().fg(Color::Gray))
        .highlight_style(
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        );
    f.render_widget(tabs, area);
}

fn draw_main(f: &mut Frame, app: &App, area: Rect) {
    let min_width = if app.tab == Tab::Lyrics && app.detail_stack.is_empty() {
        66
    } else {
        96
    };
    let show_kitty_pane = app.show_kitty && area.width >= min_width;

    let content_area = if show_kitty_pane {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(38), Constraint::Length(28)])
            .split(area);
        draw_kitty(f, app, cols[1]);
        cols[0]
    } else {
        area
    };

    if let Some(detail) = app.detail_stack.last() {
        draw_detail(f, detail, content_area);
        return;
    }

    match app.tab {
        Tab::Library => draw_library(f, app, content_area),
        Tab::Search => draw_search(f, app, content_area),
        Tab::Queue => draw_queue(f, app, content_area),
        Tab::Lyrics => draw_lyrics(f, app, content_area),
    }
}

fn draw_search(f: &mut Frame, app: &App, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(3)])
        .split(area);

    let input_border = if app.input_mode == InputMode::Search {
        Color::Yellow
    } else {
        Color::DarkGray
    };
    let title = if app.input_mode == InputMode::Search {
        " Search (INSERT — Enter to search, Esc for Normal) "
    } else {
        " Search (press '/' to type) "
    };
    let input = Paragraph::new(app.search_query.as_str()).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(input_border))
            .title(title),
    );
    f.render_widget(input, chunks[0]);

    if app.input_mode == InputMode::Search {
        f.set_cursor_position((chunks[0].x + app.search_query.len() as u16 + 1, chunks[0].y + 1));
    }

    let list_items: Vec<ListItem> = app
        .search_entries
        .iter()
        .map(|entry| match entry {
            SearchEntry::Header(label) => ListItem::new(Line::from(Span::styled(
                format!("── {label} ──"),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ))),
            SearchEntry::Item(it) => {
                let sub = it.subtitle.as_deref().unwrap_or("");
                let dur = it
                    .duration
                    .as_deref()
                    .map(|d| format!(" [{d}]"))
                    .unwrap_or_default();
                ListItem::new(Line::from(vec![
                    Span::styled(
                        format!("  [{}] ", it.kind),
                        Style::default().fg(kind_color(it.kind)),
                    ),
                    Span::raw(format!("{} ", it.title)),
                    Span::styled(format!("{sub}{dur}"), Style::default().fg(Color::DarkGray)),
                ]))
            }
        })
        .collect();

    let list = List::new(list_items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Results (Enter: play/open, a: queue, A: play next) "),
        )
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("> ");
    let mut state = ListState::default().with_selected(Some(app.search_idx));
    f.render_stateful_widget(list, chunks[1], &mut state);
}

fn draw_library(f: &mut Frame, app: &App, area: Rect) {
    let panes = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(25), Constraint::Percentage(75)])
        .split(area);

    let cats: Vec<ListItem> = LibraryCategory::ALL
        .iter()
        .map(|c| ListItem::new(c.label()))
        .collect();
    let cat_border = if app.library_focus_cats {
        Color::Cyan
    } else {
        Color::DarkGray
    };
    let cat_list = List::new(cats)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(cat_border))
                .title(" Library "),
        )
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("> ");
    let mut cat_state = ListState::default().with_selected(Some(app.library_cat_idx));
    f.render_stateful_widget(cat_list, panes[0], &mut cat_state);

    let entries: Vec<ListItem> = app
        .library_entries
        .iter()
        .map(|entry| match entry {
            LibraryEntry::Header(h) => ListItem::new(Line::from(Span::styled(
                format!("── {h} ──"),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ))),
            LibraryEntry::Browse(it) => {
                let sub = it.subtitle.as_deref().unwrap_or("");
                ListItem::new(Line::from(vec![
                    Span::styled(
                        format!("[{}] ", it.kind),
                        Style::default().fg(kind_color(it.kind)),
                    ),
                    Span::raw(format!("{} ", it.title)),
                    Span::styled(sub, Style::default().fg(Color::DarkGray)),
                ]))
            }
            LibraryEntry::LocalPlaylist { title, count, .. } => ListItem::new(Line::from(vec![
                Span::styled("[local] ", Style::default().fg(Color::Yellow)),
                Span::raw(format!("{title} ")),
                Span::styled(format!("({count} tracks)"), Style::default().fg(Color::DarkGray)),
            ])),
            LibraryEntry::Song(s) => {
                let dur = s
                    .duration
                    .as_deref()
                    .map(|d| format!(" [{d}]"))
                    .unwrap_or_default();
                ListItem::new(Line::from(vec![
                    Span::styled("[song] ", Style::default().fg(Color::Green)),
                    Span::raw(format!("{} ", s.title)),
                    Span::styled(
                        format!("{} {dur}", s.artists),
                        Style::default().fg(Color::DarkGray),
                    ),
                ]))
            }
        })
        .collect();

    let item_border = if !app.library_focus_cats {
        Color::Cyan
    } else {
        Color::DarkGray
    };
    let item_list = List::new(entries)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(item_border))
                .title(" Items (Enter: open/play, c: new, e: rename, d: delete, a: queue, P: add to playlist) "),
        )
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("> ");
    let mut item_state = ListState::default().with_selected(Some(app.library_item_idx));
    f.render_stateful_widget(item_list, panes[1], &mut item_state);
}

fn draw_queue(f: &mut Frame, app: &App, area: Rect) {
    let items: Vec<ListItem> = app
        .queue
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let is_cur = app.current_idx == Some(i);
            let marker = if is_cur { "▶ " } else { "  " };
            let dur = s
                .duration
                .as_deref()
                .map(|d| format!(" [{d}]"))
                .unwrap_or_default();
            let style = if is_cur {
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            ListItem::new(Line::from(vec![
                Span::styled(format!("{marker}{:>2}. {} ", i + 1, s.title), style),
                Span::styled(
                    format!("— {}{dur}", s.artists),
                    Style::default().fg(Color::DarkGray),
                ),
            ]))
        })
        .collect();

    let list = List::new(items)
        .block(Block::default().borders(Borders::ALL).title(format!(
            " Queue ({} tracks) — Enter: play, d: remove, c: clear, R: fetch radio ",
            app.queue.len()
        )))
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("> ");
    let mut state = ListState::default().with_selected(Some(app.queue_cursor));
    f.render_stateful_widget(list, area, &mut state);
}

fn draw_detail(f: &mut Frame, detail: &DetailPage, area: Rect) {
    match detail {
        DetailPage::Album { page, selected, .. } => {
            let title = page.title.as_deref().unwrap_or("Album");
            let artist = page.artist.as_deref().unwrap_or("");
            let sub = page.subtitle.as_deref().unwrap_or("");
            let header = format!(" {title} — {artist} ({sub}) [Esc/Backspace: back, p: play all] ");

            let items: Vec<ListItem> = page
                .items
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let dur = s.duration.as_deref().unwrap_or("");
                    ListItem::new(Line::from(vec![
                        Span::raw(format!("{:>2}. {} ", i + 1, s.title)),
                        Span::styled(
                            format!("— {} [{dur}]", s.artists),
                            Style::default().fg(Color::DarkGray),
                        ),
                    ]))
                })
                .collect();

            let list = List::new(items)
                .block(Block::default().borders(Borders::ALL).title(header))
                .highlight_style(
                    Style::default()
                        .bg(Color::DarkGray)
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                )
                .highlight_symbol("> ");
            let mut state = ListState::default().with_selected(Some(*selected));
            f.render_stateful_widget(list, area, &mut state);
        }
        DetailPage::Playlist { page, selected, .. } => {
            let title = page.title.as_deref().unwrap_or("Playlist");
            let sub = page.subtitle.as_deref().unwrap_or("");
            let header = format!(
                " {title} ({sub}) [Esc: back, p: play all, d: remove, J/K: move, e: rename, P: add to playlist] "
            );

            let items: Vec<ListItem> = page
                .items
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let dur = s.duration.as_deref().unwrap_or("");
                    ListItem::new(Line::from(vec![
                        Span::raw(format!("{:>2}. {} ", i + 1, s.title)),
                        Span::styled(
                            format!("— {} [{dur}]", s.artists),
                            Style::default().fg(Color::DarkGray),
                        ),
                    ]))
                })
                .collect();

            let list = List::new(items)
                .block(Block::default().borders(Borders::ALL).title(header))
                .highlight_style(
                    Style::default()
                        .bg(Color::DarkGray)
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                )
                .highlight_symbol("> ");
            let mut state = ListState::default().with_selected(Some(*selected));
            f.render_stateful_widget(list, area, &mut state);
        }
        DetailPage::Artist { page, selected, .. } => {
            let name = page.name.as_deref().unwrap_or("Artist");
            let subs = page.subscribers.as_deref().unwrap_or("");
            let header = format!(" {name} ({subs}) [Esc/Backspace: back] ");

            let mut items: Vec<ListItem> = Vec::new();
            for s in &page.top_songs {
                let dur = s.duration.as_deref().unwrap_or("");
                items.push(ListItem::new(Line::from(vec![
                    Span::styled("[song] ", Style::default().fg(Color::Green)),
                    Span::raw(format!("{} ", s.title)),
                    Span::styled(
                        format!("{} [{dur}]", s.artists),
                        Style::default().fg(Color::DarkGray),
                    ),
                ])));
            }
            for sec in &page.sections {
                items.push(ListItem::new(Line::from(Span::styled(
                    format!("── {} ──", sec.title),
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ))));
                for it in &sec.items {
                    let sub = it.subtitle.as_deref().unwrap_or("");
                    items.push(ListItem::new(Line::from(vec![
                        Span::styled(
                            format!("  [{}] ", it.kind),
                            Style::default().fg(kind_color(it.kind)),
                        ),
                        Span::raw(format!("{} ", it.title)),
                        Span::styled(sub, Style::default().fg(Color::DarkGray)),
                    ])));
                }
            }

            let list = List::new(items)
                .block(Block::default().borders(Borders::ALL).title(header))
                .highlight_style(
                    Style::default()
                        .bg(Color::DarkGray)
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                )
                .highlight_symbol("> ");
            let mut state = ListState::default().with_selected(Some(*selected));
            f.render_stateful_widget(list, area, &mut state);
        }
    }
}

fn draw_player_bar(f: &mut Frame, app: &App, area: Rect) {
    let block = Block::default().borders(Borders::ALL).title(" Now Playing ");
    let inner = block.inner(area);
    f.render_widget(block, area);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1)])
        .split(inner);

    let state_icon = if app.is_paused {
        "⏸"
    } else if app.is_playing {
        "▶"
    } else {
        "■"
    };

    let track_info = if let Some(t) = app.current_track() {
        format!("{} {} — {}", state_icon, t.title, t.artists)
    } else {
        format!("{state_icon} Nothing playing")
    };

    let right_info = format!(
        "Vol: {}% | Shuf: {} | Rep: {} | Auto: {}",
        app.volume,
        if app.shuffle { "ON" } else { "OFF" },
        app.repeat.label(),
        if app.autoplay { "ON" } else { "OFF" }
    );

    let top_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(10), Constraint::Length(right_info.len() as u16 + 1)])
        .split(rows[0]);

    f.render_widget(
        Paragraph::new(track_info).style(Style::default().add_modifier(Modifier::BOLD)),
        top_cols[0],
    );
    f.render_widget(
        Paragraph::new(right_info).style(Style::default().fg(Color::Cyan)),
        top_cols[1],
    );

    let eff_pos = app.effective_position_secs();
    let ratio = if app.duration_secs > 0.0 {
        (eff_pos / app.duration_secs).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let time_label = format!(
        "{} / {}",
        fmt_time(eff_pos),
        fmt_time(app.duration_secs)
    );
    let gauge = Gauge::default()
        .gauge_style(Style::default().fg(Color::Cyan).bg(Color::DarkGray))
        .ratio(ratio)
        .label(time_label);
    f.render_widget(gauge, rows[1]);
}

fn draw_status_bar(f: &mut Frame, app: &App, area: Rect) {
    let style = if app.loading {
        Style::default().fg(Color::Yellow)
    } else {
        Style::default().fg(Color::Gray)
    };
    f.render_widget(Paragraph::new(format!(" {}", app.status)).style(style), area);
}

fn draw_help_popup(f: &mut Frame, area: Rect) {
    let popup_area = centered_rect(70, 75, area);
    f.render_widget(Clear, popup_area);

    let help_text = vec![
        Line::from(Span::styled(
            "Navigation (Vim)",
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        )),
        Line::from("  j / k, Up / Down    Move cursor"),
        Line::from("  g / G               Jump to top / bottom"),
        Line::from("  Ctrl-d / Ctrl-u     Half-page down / up"),
        Line::from("  h / l, Tab          Switch pane (Library)"),
        Line::from("  1 / 2 / 3 / 4       Switch tab (Library / Search / Queue / Lyrics)"),
        Line::from("  L / v               Open Lyrics tab / Toggle vibing kitty"),
        Line::from("  , / .               Nudge lyrics sync -0.25s / +0.25s"),
        Line::from("  /                   Focus Search bar"),
        Line::from("  Enter               Play song / Open album, artist, playlist"),
        Line::from("  Esc / Backspace     Close detail view / Exit search insert mode"),
        Line::from(""),
        Line::from(Span::styled(
            "Playback & Queue",
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        )),
        Line::from("  Space               Play / Pause"),
        Line::from("  n / N (or > / <)    Next / Previous track"),
        Line::from("  [ / ] (or Left/Right) Seek -5s / +5s"),
        Line::from("  - / +               Volume -5% / +5%"),
        Line::from("  s / r / x           Toggle Shuffle / Repeat / Autoplay radio"),
        Line::from("  a / A               Append to queue / Play next"),
        Line::from("  P                   Add selected song to a playlist"),
        Line::from("  R                   Start radio from selected song (or current track)"),
        Line::from("  p                   Play entire album or playlist (in detail view)"),
        Line::from("  c / e / d           Create / Rename / Delete playlist (Library)"),
        Line::from("  d / J / K / e       Remove / Move down / Move up / Rename (Playlist)"),
        Line::from("  d / c               Remove / Clear (in Queue tab)"),
        Line::from("  U                   Check / install update (or restart)"),
        Line::from("  ? / q               Toggle Help / Quit"),
    ];

    let popup = Paragraph::new(help_text)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan))
                .title(" Keybindings (press ? or Esc to close) "),
        )
        .wrap(Wrap { trim: false });
    f.render_widget(popup, popup_area);
}

fn draw_lyrics(f: &mut Frame, app: &App, area: Rect) {
    let source_tag = match &app.lyrics_state {
        LyricsState::Loaded(LyricsData::Synced {
            source,
            word_timed: true,
            ..
        }) => format!(" — {source} (word-synced)"),
        LyricsState::Loaded(LyricsData::Synced { source, .. }) => format!(" — {source} (synced)"),
        LyricsState::Loaded(LyricsData::Plain { source, .. }) => format!(" — {source} (plain)"),
        _ => String::new(),
    };
    let offset_tag = if app.lyrics_offset_ms != 0 {
        format!(" [{:+.2}s]", app.lyrics_offset_ms as f64 / 1000.0)
    } else {
        String::new()
    };
    let title = format!(" Lyrics{source_tag}{offset_tag} (,/.: sync, v: kitty) ");
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan))
        .title(title);
    let inner = block.inner(area);
    f.render_widget(block, area);

    let Some(track) = app.current_track() else {
        let p = Paragraph::new(vec![
            Line::from(""),
            Line::from(Span::styled(
                "♪ Play a song to see lyrics here ♪",
                Style::default().fg(Color::Cyan),
            )),
        ])
        .alignment(Alignment::Center);
        f.render_widget(p, inner);
        return;
    };

    if inner.height < 3 || inner.width < 10 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(2), Constraint::Min(1)])
        .split(inner);

    let note = ["♪", "♫", "*", "~"][((app.anim_tick / 6) as usize) % 4];
    let header_line = Line::from(vec![
        Span::styled(format!(" {note} "), Style::default().fg(Color::LightMagenta)),
        Span::styled(
            track.title.as_str(),
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" — {}", track.artists),
            Style::default().fg(Color::Gray),
        ),
    ]);
    let divider = Line::from(Span::styled(
        " ".repeat(inner.width as usize).replace(' ', "─"),
        Style::default().fg(Color::DarkGray),
    ));
    f.render_widget(Paragraph::new(vec![header_line, divider]), chunks[0]);

    let body = chunks[1];
    match &app.lyrics_state {
        LyricsState::Idle | LyricsState::Loading => {
            let phase = (app.anim_tick as usize / 4) % 4;
            let dots = match phase {
                0 => ".  ",
                1 => ".. ",
                2 => "...",
                _ => " ..",
            };
            let spinner = ["♪", "♫", "✧", "♫"][phase];
            let msg = Line::from(vec![
                Span::styled(format!("{spinner} "), Style::default().fg(Color::LightMagenta)),
                Span::styled(
                    format!("Fetching lyrics{dots}"),
                    Style::default().fg(Color::Cyan),
                ),
            ]);
            let pad = body.height / 2;
            let mut lines = vec![Line::from(""); pad as usize];
            lines.push(msg);
            f.render_widget(Paragraph::new(lines).alignment(Alignment::Center), body);
        }
        LyricsState::Loaded(LyricsData::Unavailable) => {
            let pad = body.height / 2;
            let mut lines = vec![Line::from(""); pad as usize];
            lines.push(Line::from(Span::styled(
                "No lyrics found for this track ( =^.^= )",
                Style::default().fg(Color::DarkGray),
            )));
            f.render_widget(Paragraph::new(lines).alignment(Alignment::Center), body);
        }
        LyricsState::Loaded(LyricsData::Plain { lines, footer, .. }) => {
            let max_w = (body.width as usize).saturating_sub(4).max(12);
            let mut rendered: Vec<Line> = Vec::new();
            for l in lines {
                if l.trim().is_empty() {
                    rendered.push(Line::from(""));
                } else {
                    for seg in wrap_text(l, max_w) {
                        rendered.push(Line::from(Span::styled(
                            seg,
                            Style::default().fg(Color::White),
                        )));
                    }
                }
            }
            if let Some(foot) = footer {
                rendered.push(Line::from(""));
                for seg in wrap_text(foot, max_w) {
                    rendered.push(Line::from(Span::styled(
                        seg,
                        Style::default().fg(Color::DarkGray),
                    )));
                }
            }
            let max_scroll = rendered.len().saturating_sub(body.height as usize);
            let start = app.lyrics_scroll.min(max_scroll);
            let visible: Vec<Line> = rendered
                .into_iter()
                .skip(start)
                .take(body.height as usize)
                .collect();
            f.render_widget(Paragraph::new(visible).alignment(Alignment::Center), body);
        }
        LyricsState::Loaded(LyricsData::Synced { lines, .. }) => {
            let pos_ms = (app.effective_position_secs() * 1000.0) as i64 + app.lyrics_offset_ms;
            let active = lyrics::active_lyric_index(lines, pos_ms);
            let max_w = (body.width as usize).saturating_sub(6).max(12);

            let mut rows: Vec<Line> = Vec::new();
            let mut active_row_center: usize = 0;

            if active.is_none() {
                rows.push(animated_interlude_line(app.anim_tick));
                rows.push(Line::from(""));
            }

            let anim_step = (app.anim_tick / 4) as usize;
            let prefix_sym = ["♪ ", "♫ ", "✧ ", "~ "][anim_step % 4];
            let prefix_color = [
                Color::LightMagenta,
                Color::LightCyan,
                Color::Yellow,
                Color::LightMagenta,
            ][anim_step % 4];

            for (i, line) in lines.iter().enumerate() {
                let is_active = active == Some(i);
                let is_past = active.is_some_and(|a| i < a);
                let text = line.text.trim();

                if is_active {
                    active_row_center = rows.len();
                    if text.is_empty() {
                        rows.push(animated_interlude_line(app.anim_tick));
                    } else {
                        let line_end = line.end_time_ms.unwrap_or_else(|| {
                            lines
                                .get(i + 1)
                                .map(|n| n.time_ms)
                                .unwrap_or_else(|| line.time_ms.saturating_add(4000))
                        });
                        let synth;
                        let words: &[LyricWord] = match line.words.as_deref() {
                            Some(w) if !w.is_empty() => w,
                            _ => {
                                synth = lyrics::synthesize_line_words(text, line.time_ms, line_end);
                                &synth
                            }
                        };
                        rows.extend(render_variable_fill_words(
                            words,
                            pos_ms.max(0) as u64,
                            max_w,
                            prefix_sym,
                            prefix_color,
                        ));
                    }
                    rows.push(Line::from(""));
                } else {
                    if text.is_empty() {
                        continue;
                    }
                    let style = if is_past {
                        Style::default().fg(Color::DarkGray)
                    } else if active.is_some_and(|a| i == a + 1) {
                        Style::default().fg(Color::Gray)
                    } else {
                        Style::default().fg(Color::DarkGray)
                    };
                    for seg in wrap_text(text, max_w) {
                        rows.push(Line::from(Span::styled(seg, style)));
                    }
                }
            }

            let h = body.height as usize;
            let start = if active.is_some() {
                active_row_center
                    .saturating_sub(h / 2)
                    .min(rows.len().saturating_sub(h))
            } else {
                0
            };
            let visible: Vec<Line> = rows.into_iter().skip(start).take(h).collect();
            f.render_widget(Paragraph::new(visible).alignment(Alignment::Center), body);
        }
    }
}

fn render_variable_fill_words(
    words: &[LyricWord],
    pos_ms: u64,
    max_w: usize,
    prefix_sym: &'static str,
    prefix_color: Color,
) -> Vec<Line<'static>> {
    // Group syllables that share a word (no whitespace boundary) so wrapping never splits mid-word.
    let mut groups: Vec<&[LyricWord]> = Vec::new();
    let mut start = 0;
    for (idx, w) in words.iter().enumerate() {
        let ends_with_ws = w.text.chars().last().is_some_and(char::is_whitespace);
        let next_starts_ws = words
            .get(idx + 1)
            .and_then(|n| n.text.chars().next())
            .is_some_and(char::is_whitespace);
        if ends_with_ws || next_starts_ws || idx + 1 == words.len() {
            groups.push(&words[start..=idx]);
            start = idx + 1;
        }
    }

    let mut visual_rows: Vec<Vec<&LyricWord>> = Vec::new();
    let mut cur_row: Vec<&LyricWord> = Vec::new();
    let mut cur_len = 0usize;

    for grp in groups {
        let grp_len: usize = grp.iter().map(|w| w.text.chars().count()).sum();
        if cur_len > 0 && cur_len + grp_len > max_w {
            visual_rows.push(std::mem::take(&mut cur_row));
            cur_len = 0;
        }
        for w in grp {
            cur_len += w.text.chars().count();
            cur_row.push(w);
        }
    }
    if !cur_row.is_empty() {
        visual_rows.push(cur_row);
    }

    let mut out = Vec::with_capacity(visual_rows.len());
    for (r_idx, row_words) in visual_rows.into_iter().enumerate() {
        let mut spans = Vec::new();
        if r_idx == 0 {
            spans.push(Span::styled(
                prefix_sym,
                Style::default()
                    .fg(prefix_color)
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            spans.push(Span::raw("  "));
        }

        for w in row_words {
            let chars: Vec<char> = w.text.chars().collect();
            let take = if pos_ms >= w.end_ms {
                chars.len()
            } else if pos_ms <= w.start_ms {
                0
            } else {
                let span = w.end_ms.saturating_sub(w.start_ms).max(1) as f64;
                let frac = (pos_ms.saturating_sub(w.start_ms) as f64 / span).clamp(0.0, 1.0);
                (chars.len() as f64 * frac).round() as usize
            };

            let sung: String = chars[..take].iter().collect();
            let rest: String = chars[take..].iter().collect();
            let (sung_style, rest_style) = if w.bg {
                (
                    Style::default()
                        .fg(Color::LightMagenta)
                        .add_modifier(Modifier::BOLD),
                    Style::default().fg(Color::DarkGray),
                )
            } else {
                (
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                    Style::default().fg(Color::Cyan),
                )
            };

            if !sung.is_empty() {
                spans.push(Span::styled(sung, sung_style));
            }
            if !rest.is_empty() {
                spans.push(Span::styled(rest, rest_style));
            }
        }
        out.push(Line::from(spans));
    }
    out
}

fn animated_interlude_line(anim_tick: u64) -> Line<'static> {
    let pos = (anim_tick as usize / 4) % 5;
    let mut spans = Vec::new();
    for i in 0..5 {
        if i > 0 {
            spans.push(Span::raw("  "));
        }
        if i == pos {
            let sym = if (anim_tick / 4) % 2 == 0 { "♪" } else { "♫" };
            spans.push(Span::styled(
                sym,
                Style::default()
                    .fg(Color::LightMagenta)
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            spans.push(Span::styled("·", Style::default().fg(Color::DarkGray)));
        }
    }
    Line::from(spans)
}

fn draw_kitty(f: &mut Frame, app: &App, area: Rect) {
    let vibing = app.is_playing && !app.is_paused;
    let border_color = if vibing {
        match (app.anim_tick / 8) % 3 {
            0 => Color::LightMagenta,
            1 => Color::Cyan,
            _ => Color::LightCyan,
        }
    } else if app.loading {
        Color::Yellow
    } else {
        Color::DarkGray
    };

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color))
        .title(" Kitty ♪ ");
    let inner = block.inner(area);
    f.render_widget(block, area);

    if inner.height < 8 || inner.width < 18 {
        return;
    }

    let step = (app.anim_tick / 4) as usize;
    let mut lines: Vec<Line> = Vec::new();

    if vibing {
        let f_idx = step % 4;
        let note_rows = [
            ("   ♪         *   ", "       ♫    .    "),
            ("     ♫   .     ♪ ", "  *        ♪     "),
            ("  *    ♪      ♫  ", "     ♪        *  "),
            ("     ♪     ♫   . ", "  ♫     *        "),
        ];
        let (n1, n2) = note_rows[f_idx];
        let bounce = if f_idx % 2 == 0 { "" } else { " " };

        let faces = [
            "( ^w^ )",
            "( ^o^ )",
            "( ~w^ )",
            "( -w- )",
        ];
        let paws = [
            "/(> ♪ )\\",
            "/( ♫ <)\\",
            "/(> * <)\\",
            "/( ♪  )\\",
        ];
        let tails = ["~ ", " ~", "~'", "~~"];
        let mouth_ch = ["u", "w", "-", "v"];

        lines.push(Line::from(Span::styled(
            n1,
            Style::default().fg(Color::LightMagenta),
        )));
        lines.push(Line::from(Span::styled(
            n2,
            Style::default().fg(Color::Cyan),
        )));
        if f_idx % 2 == 1 {
            lines.push(Line::from(""));
        }
        lines.push(Line::from(Span::styled(
            format!("{bounce}.-----."),
            Style::default().fg(Color::Cyan),
        )));
        lines.push(Line::from(vec![
            Span::styled(format!("{bounce}_/ "), Style::default().fg(Color::Cyan)),
            Span::styled("/\\_/\\", Style::default().fg(Color::White).add_modifier(Modifier::BOLD)),
            Span::styled(" \\_", Style::default().fg(Color::Cyan)),
        ]));
        lines.push(Line::from(vec![
            Span::styled(format!("{bounce}| |"), Style::default().fg(Color::Cyan)),
            Span::styled(
                faces[f_idx],
                Style::default().fg(Color::White).add_modifier(Modifier::BOLD),
            ),
            Span::styled("| |", Style::default().fg(Color::Cyan)),
        ]));
        lines.push(Line::from(vec![
            Span::styled(format!("{bounce}|_| "), Style::default().fg(Color::Cyan)),
            Span::styled(
                format!("\\ {} /", mouth_ch[f_idx]),
                Style::default().fg(Color::LightMagenta),
            ),
            Span::styled(" |_|", Style::default().fg(Color::Cyan)),
        ]));
        lines.push(Line::from(Span::styled(
            format!("{bounce}{}", paws[f_idx]),
            Style::default().fg(Color::White),
        )));
        lines.push(Line::from(vec![
            Span::styled(format!("{bounce}(\")_(\")"), Style::default().fg(Color::White)),
            Span::styled(tails[f_idx], Style::default().fg(Color::LightMagenta)),
        ]));
        if f_idx % 2 == 0 {
            lines.push(Line::from(""));
        }
        lines.push(Line::from(""));
        lines.push(eq_bar_line(step, true));
        lines.push(Line::from(""));
        let vibe_msg = match (step / 2) % 3 {
            0 => "♪ vibing...",
            1 => "♫ jammin'!",
            _ => "✧ feelin' it",
        };
        lines.push(Line::from(Span::styled(
            vibe_msg,
            Style::default().fg(Color::LightMagenta),
        )));
    } else if app.is_paused {
        let z_idx = (step / 2) % 4;
        let z1 = ["           z     ", "         z   Z   ", "       z   Z   z ", "           Z     "][z_idx];
        lines.push(Line::from(Span::styled(z1, Style::default().fg(Color::DarkGray))));
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(".-----.", Style::default().fg(Color::DarkGray))));
        lines.push(Line::from(Span::styled("_/ /\\_/\\ \\_", Style::default().fg(Color::Gray))));
        lines.push(Line::from(Span::styled("| |( -.- )| |", Style::default().fg(Color::Gray))));
        lines.push(Line::from(Span::styled("|_| \\ _ / |_|", Style::default().fg(Color::Gray))));
        lines.push(Line::from(Span::styled("/(   )\\", Style::default().fg(Color::Gray))));
        lines.push(Line::from(Span::styled("(\")_(\")___~", Style::default().fg(Color::Gray))));
        lines.push(Line::from(""));
        lines.push(eq_bar_line(step, false));
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "zZz paused...",
            Style::default().fg(Color::DarkGray),
        )));
    } else if app.loading {
        let eyes = if step % 2 == 0 { "( o.o )" } else { "( O.o )" };
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(".-----.", Style::default().fg(Color::Yellow))));
        lines.push(Line::from(Span::styled("_/ /\\_/\\ \\_", Style::default().fg(Color::White))));
        lines.push(Line::from(Span::styled(format!("| |{eyes}| |"), Style::default().fg(Color::White))));
        lines.push(Line::from(Span::styled("|_| \\ o / |_|", Style::default().fg(Color::White))));
        lines.push(Line::from(Span::styled("/(   )\\", Style::default().fg(Color::White))));
        lines.push(Line::from(Span::styled("(\")_(\")~", Style::default().fg(Color::White))));
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "tuning in...",
            Style::default().fg(Color::Yellow),
        )));
    } else {
        let blink = (step % 12) == 0;
        let eyes = if blink { "( -w- )" } else { "( ^w^ )" };
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(".-----.", Style::default().fg(Color::DarkGray))));
        lines.push(Line::from(Span::styled("_/ /\\_/\\ \\_", Style::default().fg(Color::Gray))));
        lines.push(Line::from(Span::styled(format!("| |{eyes}| |"), Style::default().fg(Color::White))));
        lines.push(Line::from(Span::styled("|_| \\ w / |_|", Style::default().fg(Color::Gray))));
        lines.push(Line::from(Span::styled("/(   )\\", Style::default().fg(Color::Gray))));
        lines.push(Line::from(Span::styled("(\")_(\")~", Style::default().fg(Color::Gray))));
        lines.push(Line::from(""));
        lines.push(eq_bar_line(step, false));
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "ready for tunes",
            Style::default().fg(Color::DarkGray),
        )));
    }

    let top_pad = inner.height.saturating_sub(lines.len() as u16) / 2;
    let mut padded = vec![Line::from(""); top_pad as usize];
    padded.extend(lines);
    f.render_widget(Paragraph::new(padded).alignment(Alignment::Center), inner);
}

fn eq_bar_line(step: usize, active: bool) -> Line<'static> {
    const BARS: [&str; 7] = ["▁", "▂", "▃", "▄", "▅", "▆", "▇"];
    if !active {
        return Line::from(Span::styled(
            "▁ ▁ ▁ ▁ ▁ ▁ ▁",
            Style::default().fg(Color::DarkGray),
        ));
    }
    let colors = [
        Color::Cyan,
        Color::LightCyan,
        Color::LightMagenta,
        Color::White,
        Color::LightMagenta,
        Color::LightCyan,
        Color::Cyan,
    ];
    let mut spans = Vec::new();
    for i in 0..7 {
        if i > 0 {
            spans.push(Span::raw(" "));
        }
        let h = ((step * 3 + i * 5 + ((step + i) % 3) * 2) % 6) + 1;
        spans.push(Span::styled(BARS[h], Style::default().fg(colors[i])));
    }
    Line::from(spans)
}

fn wrap_text(text: &str, max_width: usize) -> Vec<String> {
    if max_width == 0 || text.chars().count() <= max_width {
        return vec![text.to_owned()];
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut cur_len = 0;

    for word in text.split_whitespace() {
        let w_len = word.chars().count();
        if cur_len == 0 {
            if w_len <= max_width {
                current.push_str(word);
                cur_len = w_len;
            } else {
                for ch in word.chars() {
                    if cur_len == max_width {
                        lines.push(std::mem::take(&mut current));
                        cur_len = 0;
                    }
                    current.push(ch);
                    cur_len += 1;
                }
            }
        } else if cur_len + 1 + w_len <= max_width {
            current.push(' ');
            current.push_str(word);
            cur_len += 1 + w_len;
        } else {
            lines.push(std::mem::take(&mut current));
            current.push_str(word);
            cur_len = w_len;
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn draw_modal(f: &mut Frame, modal: &Modal, area: Rect) {
    match modal {
        Modal::CreatePlaylistTarget { selected } => {
            let popup_area = centered_rect(48, 28, area);
            f.render_widget(Clear, popup_area);
            let options = [
                "Local Playlist (stored on this device)",
                "YouTube Music Playlist (private)",
            ];
            let items: Vec<ListItem> = options.iter().map(|o| ListItem::new(*o)).collect();
            let list = List::new(items)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(Color::Cyan))
                        .title(" Create Playlist Where? (Enter: choose, Esc: cancel) "),
                )
                .highlight_style(
                    Style::default()
                        .bg(Color::DarkGray)
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                )
                .highlight_symbol("> ");
            let mut state = ListState::default().with_selected(Some(*selected));
            f.render_stateful_widget(list, popup_area, &mut state);
        }
        Modal::TextPrompt { title, buffer, .. } => {
            let popup_area = centered_rect(54, 20, area);
            f.render_widget(Clear, popup_area);
            let p = Paragraph::new(format!("{buffer}_")).block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(Color::Yellow))
                    .title(format!(" {title} (Enter: save, Esc: cancel) ")),
            );
            f.render_widget(p, popup_area);
        }
        Modal::Confirm { message, .. } => {
            let popup_area = centered_rect(54, 22, area);
            f.render_widget(Clear, popup_area);
            let p = Paragraph::new(vec![
                Line::from(""),
                Line::from(message.as_str()),
                Line::from(""),
                Line::from(Span::styled(
                    "Press 'y' or Enter to confirm, 'n' or Esc to cancel",
                    Style::default().fg(Color::DarkGray),
                )),
            ])
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(Color::Red))
                    .title(" Confirm "),
            )
            .wrap(Wrap { trim: false });
            f.render_widget(p, popup_area);
        }
        Modal::PlaylistPicker {
            song,
            playlists,
            selected,
            loading,
        } => {
            let popup_area = centered_rect(60, 55, area);
            f.render_widget(Clear, popup_area);
            let items: Vec<ListItem> = if playlists.is_empty() {
                vec![ListItem::new(if *loading {
                    "Loading playlists..."
                } else {
                    "No playlists found"
                })]
            } else {
                playlists
                    .iter()
                    .map(|p| match p {
                        LastPlaylist::Local { title, .. } => ListItem::new(Line::from(vec![
                            Span::styled("[Local] ", Style::default().fg(Color::Green)),
                            Span::raw(title.as_str()),
                        ])),
                        LastPlaylist::Remote { title, .. } => ListItem::new(Line::from(vec![
                            Span::styled("[YTM]   ", Style::default().fg(Color::Yellow)),
                            Span::raw(title.as_str()),
                        ])),
                    })
                    .collect()
            };
            let title = if *loading {
                format!(" Add \"{}\" to Playlist (loading YTM...) ", song.title)
            } else {
                format!(" Add \"{}\" to Playlist (Enter: add, Esc: cancel) ", song.title)
            };
            let list = List::new(items)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(Color::Cyan))
                        .title(title),
                )
                .highlight_style(
                    Style::default()
                        .bg(Color::DarkGray)
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                )
                .highlight_symbol("> ");
            let mut state = ListState::default().with_selected(if playlists.is_empty() {
                None
            } else {
                Some((*selected).min(playlists.len() - 1))
            });
            f.render_stateful_widget(list, popup_area, &mut state);
        }
    }
}

fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let popup_layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(r);

    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(popup_layout[1])[1]
}

fn kind_color(kind: &str) -> Color {
    match kind {
        "song" => Color::Green,
        "album" => Color::Magenta,
        "artist" => Color::Cyan,
        "playlist" => Color::Yellow,
        _ => Color::Gray,
    }
}

fn fmt_time(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let m = total / 60;
    let s = total % 60;
    format!("{m:02}:{s:02}")
}
