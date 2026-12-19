use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Gauge, List, ListItem, ListState, Paragraph, Tabs, Wrap},
    Frame,
};

use crate::app::{
    App, DetailPage, InputMode, LibraryCategory, LibraryEntry, Modal, SearchEntry, Tab,
};
use crate::session::LastPlaylist;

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
    let titles = vec!["[1] Library", "[2] Search", "[3] Queue"];
    let selected = match app.tab {
        Tab::Library => 0,
        Tab::Search => 1,
        Tab::Queue => 2,
    };
    let tabs = Tabs::new(titles)
        .select(selected)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!(" limusic-tui ({}) | ? Help ", app.auth_label)),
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
    if let Some(detail) = app.detail_stack.last() {
        draw_detail(f, detail, area);
        return;
    }

    match app.tab {
        Tab::Library => draw_library(f, app, area),
        Tab::Search => draw_search(f, app, area),
        Tab::Queue => draw_queue(f, app, area),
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

    let ratio = if app.duration_secs > 0.0 {
        (app.position_secs / app.duration_secs).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let time_label = format!(
        "{} / {}",
        fmt_time(app.position_secs),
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
        Line::from("  1 / 2 / 3           Switch tab (Library / Search / Queue)"),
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
