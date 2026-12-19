use std::path::PathBuf;

use innertube::{Locale, Session, SongItem};
use rusqlite::{Connection, OpenFlags};

/// Where the loaded session came from, for display in the top bar.
#[derive(Debug, Clone)]
pub struct LoadedSession {
    pub session: Session,
    pub source: &'static str,
}

/// Load a YouTube Music session without modifying any existing desktop database.
///
/// Priority:
/// 1. `LIMUSIC_COOKIE` environment variable
/// 2. `~/.config/limusic-tui/cookie.txt`
/// 3. `~/.local/share/com.limusic.desktop/limusic.sqlite` (read-only)
/// 4. Anonymous session
pub fn load_session() -> LoadedSession {
    if let Ok(cookie) = std::env::var("LIMUSIC_COOKIE") {
        let trimmed = cookie.trim().to_owned();
        if !trimmed.is_empty() {
            return LoadedSession {
                session: Session {
                    locale: Locale::default(),
                    visitor_data: None,
                    data_sync_id: None,
                    cookie: Some(trimmed),
                    page_id: None,
                },
                source: "env:LIMUSIC_COOKIE",
            };
        }
    }

    if let Some(config_dir) = dirs::config_dir() {
        let cookie_path = config_dir.join("limusic-tui").join("cookie.txt");
        if let Ok(contents) = std::fs::read_to_string(&cookie_path) {
            let trimmed = contents.trim().to_owned();
            if !trimmed.is_empty() {
                return LoadedSession {
                    session: Session {
                        locale: Locale::default(),
                        visitor_data: None,
                        data_sync_id: None,
                        cookie: Some(trimmed),
                        page_id: None,
                    },
                    source: "limusic-tui/cookie.txt",
                };
            }
        }
    }

    if let Some(db_path) = desktop_db_path() {
        if db_path.exists() {
            if let Some(session) = load_from_desktop_db(&db_path) {
                return LoadedSession {
                    session,
                    source: "limusic.sqlite",
                };
            }
        }
    }

    LoadedSession {
        session: Session {
            locale: Locale::default(),
            visitor_data: None,
            data_sync_id: None,
            cookie: None,
            page_id: None,
        },
        source: "anonymous",
    }
}

fn desktop_db_path() -> Option<PathBuf> {
    dirs::data_local_dir().map(|d| d.join("com.limusic.desktop").join("limusic.sqlite"))
}

fn load_from_desktop_db(path: &PathBuf) -> Option<Session> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags).ok()?;

    let active_id: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key = 'active_account'",
            [],
            |r| r.get(0),
        )
        .ok();

    let row: Option<(String, Option<String>, Option<String>)> = if let Some(ref id) = active_id {
        conn.query_row(
            "SELECT session_cookie, data_sync_id, visitor_data FROM accounts WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok()
    } else {
        conn.query_row(
            "SELECT session_cookie, data_sync_id, visitor_data FROM accounts ORDER BY added_at, id LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok()
    };

    if let Some((cookie, data_sync_id, visitor_data)) = row {
        if !cookie.trim().is_empty() {
            return Some(Session {
                locale: Locale::default(),
                visitor_data,
                data_sync_id,
                cookie: Some(cookie),
                page_id: None,
            });
        }
    }

    let legacy_cookie: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key = 'session_cookie'",
            [],
            |r| r.get(0),
        )
        .ok();

    legacy_cookie.filter(|c| !c.trim().is_empty()).map(|cookie| Session {
        locale: Locale::default(),
        visitor_data: None,
        data_sync_id: None,
        cookie: Some(cookie),
        page_id: None,
    })
}

#[derive(Debug, Clone)]
pub struct LocalPlaylistSummary {
    pub id: i64,
    pub title: String,
    pub count: usize,
}

fn open_desktop_db_ro() -> Option<Connection> {
    let path = desktop_db_path()?;
    if !path.exists() {
        return None;
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    Connection::open_with_flags(path, flags).ok()
}

pub fn load_local_playlists() -> Vec<LocalPlaylistSummary> {
    let Some(conn) = open_desktop_db_ro() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT p.id, p.title, (SELECT COUNT(*) FROM local_playlist_tracks t WHERE t.playlist_id = p.id) \
         FROM local_playlists p ORDER BY p.updated_at DESC, p.id DESC",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok(LocalPlaylistSummary {
                id: r.get(0)?,
                title: r.get(1)?,
                count: r.get::<_, i64>(2)?.max(0) as usize,
            })
        }) {
            out.extend(rows.flatten());
        }
    }
    out
}

pub fn load_local_playlist_tracks(playlist_id: i64) -> Result<(String, Vec<SongItem>), String> {
    let conn = open_desktop_db_ro().ok_or_else(|| "limusic.sqlite not found".to_owned())?;
    let title: String = conn
        .query_row(
            "SELECT title FROM local_playlists WHERE id = ?1",
            [playlist_id],
            |r| r.get(0),
        )
        .map_err(|e| format!("failed to load local playlist: {e}"))?;

    let sql_with_pos = "SELECT id, song_json FROM local_playlist_tracks WHERE playlist_id = ?1 ORDER BY COALESCE(pos, id), id ASC";
    let sql_fallback = "SELECT id, song_json FROM local_playlist_tracks WHERE playlist_id = ?1 ORDER BY id ASC";
    let mut stmt = conn
        .prepare(sql_with_pos)
        .or_else(|_| conn.prepare(sql_fallback))
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([playlist_id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        .map_err(|e| e.to_string())?;

    let mut items = Vec::new();
    for (row_id, json_str) in rows.flatten() {
        if let Ok(mut song) = serde_json::from_str::<SongItem>(&json_str) {
            song.set_video_id = Some(row_id.to_string());
            items.push(song);
        }
    }
    Ok((title, items))
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn ensure_local_playlist_schema(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS local_playlists (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            title       TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            created_at  INTEGER NOT NULL,
            updated_at  INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS local_playlist_tracks (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            playlist_id INTEGER NOT NULL,
            video_id    TEXT NOT NULL,
            song_json   TEXT NOT NULL,
            added_at    INTEGER NOT NULL,
            pos         INTEGER,
            UNIQUE (playlist_id, video_id)
        );
        CREATE INDEX IF NOT EXISTS local_playlist_tracks_video
            ON local_playlist_tracks(video_id);",
    )
    .map_err(|e| e.to_string())?;
    let _ = conn.execute("ALTER TABLE local_playlist_tracks ADD COLUMN pos INTEGER", []);
    let _ = conn.execute(
        "UPDATE local_playlist_tracks SET pos = id WHERE pos IS NULL",
        [],
    );
    Ok(())
}

fn open_desktop_db_rw() -> Result<Connection, String> {
    let path = desktop_db_path().ok_or_else(|| "data_local_dir unavailable".to_owned())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let conn = Connection::open(&path).map_err(|e| e.to_string())?;
    ensure_local_playlist_schema(&conn)?;
    Ok(conn)
}

pub fn create_local_playlist(title: &str) -> Result<i64, String> {
    let conn = open_desktop_db_rw()?;
    create_local_playlist_in(&conn, title)
}

pub fn rename_local_playlist(id: i64, title: &str) -> Result<(), String> {
    let conn = open_desktop_db_rw()?;
    rename_local_playlist_in(&conn, id, title)
}

pub fn delete_local_playlist(id: i64) -> Result<(), String> {
    let conn = open_desktop_db_rw()?;
    delete_local_playlist_in(&conn, id)
}

pub fn add_track_to_local_playlist(playlist_id: i64, song: &SongItem) -> Result<bool, String> {
    let conn = open_desktop_db_rw()?;
    add_track_to_local_playlist_in(&conn, playlist_id, song)
}

pub fn remove_track_from_local_playlist(playlist_id: i64, row_id: i64) -> Result<(), String> {
    let conn = open_desktop_db_rw()?;
    remove_track_from_local_playlist_in(&conn, playlist_id, row_id)
}

pub fn move_local_playlist_track(
    playlist_id: i64,
    row_id: i64,
    before_row_id: Option<i64>,
) -> Result<(), String> {
    let conn = open_desktop_db_rw()?;
    move_local_playlist_track_in(&conn, playlist_id, row_id, before_row_id)
}

fn create_local_playlist_in(conn: &Connection, title: &str) -> Result<i64, String> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Err("Playlist title cannot be empty".to_owned());
    }
    let now = now_secs();
    conn.execute(
        "INSERT INTO local_playlists(title, created_at, updated_at) VALUES(?1, ?2, ?2)",
        rusqlite::params![trimmed, now],
    )
    .map_err(|e| e.to_string())?;
    Ok(conn.last_insert_rowid())
}

fn rename_local_playlist_in(conn: &Connection, id: i64, title: &str) -> Result<(), String> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Err("Playlist title cannot be empty".to_owned());
    }
    let now = now_secs();
    let n = conn
        .execute(
            "UPDATE local_playlists SET title = ?1, updated_at = ?2 WHERE id = ?3",
            rusqlite::params![trimmed, now, id],
        )
        .map_err(|e| e.to_string())?;
    if n == 0 {
        return Err("Local playlist not found".to_owned());
    }
    Ok(())
}

fn delete_local_playlist_in(conn: &Connection, id: i64) -> Result<(), String> {
    conn.execute(
        "DELETE FROM local_playlist_tracks WHERE playlist_id = ?1",
        [id],
    )
    .map_err(|e| e.to_string())?;
    conn.execute("DELETE FROM local_playlists WHERE id = ?1", [id])
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn add_track_to_local_playlist_in(
    conn: &Connection,
    playlist_id: i64,
    song: &SongItem,
) -> Result<bool, String> {
    let now = now_secs();
    let mut stored = song.clone();
    stored.set_video_id = None;
    let json = serde_json::to_string(&stored).map_err(|e| e.to_string())?;
    let n = conn
        .execute(
            "INSERT OR IGNORE INTO local_playlist_tracks(playlist_id, video_id, song_json, added_at, pos)
             VALUES(?1, ?2, ?3, ?4,
             (SELECT COALESCE(MAX(pos), 0) + 1 FROM local_playlist_tracks WHERE playlist_id = ?1))",
            rusqlite::params![playlist_id, song.video_id, json, now],
        )
        .map_err(|e| e.to_string())?;
    if n > 0 {
        conn.execute(
            "UPDATE local_playlists SET updated_at = ?1 WHERE id = ?2",
            [now, playlist_id],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(n > 0)
}

fn remove_track_from_local_playlist_in(
    conn: &Connection,
    playlist_id: i64,
    row_id: i64,
) -> Result<(), String> {
    let now = now_secs();
    conn.execute(
        "DELETE FROM local_playlist_tracks WHERE playlist_id = ?1 AND id = ?2",
        [playlist_id, row_id],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "UPDATE local_playlists SET updated_at = ?1 WHERE id = ?2",
        [now, playlist_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn move_local_playlist_track_in(
    conn: &Connection,
    playlist_id: i64,
    row_id: i64,
    before_row_id: Option<i64>,
) -> Result<(), String> {
    let now = now_secs();
    let mut ids: Vec<i64> = {
        let mut stmt = conn
            .prepare(
                "SELECT id FROM local_playlist_tracks WHERE playlist_id = ?1 ORDER BY COALESCE(pos, id), id",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([playlist_id], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<i64>, _>>()
            .map_err(|e| e.to_string())?
    };

    let idx = ids
        .iter()
        .position(|&x| x == row_id)
        .ok_or_else(|| "Track not found in playlist".to_owned())?;
    ids.remove(idx);

    match before_row_id {
        Some(b) => {
            let target_idx = ids
                .iter()
                .position(|&x| x == b)
                .ok_or_else(|| "Target track not found in playlist".to_owned())?;
            ids.insert(target_idx, row_id);
        }
        None => ids.push(row_id),
    }

    for (pos, track_id) in ids.iter().enumerate() {
        conn.execute(
            "UPDATE local_playlist_tracks SET pos = ?1 WHERE playlist_id = ?2 AND id = ?3",
            rusqlite::params![pos as i64, playlist_id, track_id],
        )
        .map_err(|e| e.to_string())?;
    }
    conn.execute(
        "UPDATE local_playlists SET updated_at = ?1 WHERE id = ?2",
        [now, playlist_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn load_local_history(limit: usize) -> Vec<SongItem> {
    let Some(conn) = open_desktop_db_ro() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT s.song_json FROM listens l \
         JOIN listen_songs s ON s.video_id = l.video_id \
         GROUP BY l.video_id \
         ORDER BY MAX(l.played_at) DESC \
         LIMIT ?1",
    ) {
        if let Ok(rows) = stmt.query_map([limit as i64], |r| r.get::<_, String>(0)) {
            for json_str in rows.flatten() {
                if let Ok(song) = serde_json::from_str::<SongItem>(&json_str) {
                    out.push(song);
                }
            }
        }
    }
    out
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LastPlaylist {
    Remote { id: String, title: String },
    Local { id: i64, title: String },
}

fn last_playlist_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("limusic-tui").join("last_playlist.json"))
}

pub fn load_last_playlist() -> Option<LastPlaylist> {
    let path = last_playlist_path()?;
    let contents = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&contents).ok()
}

pub fn save_last_playlist(pl: &LastPlaylist) {
    let Some(path) = last_playlist_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(pl) {
        let _ = std::fs::write(path, json);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_session_succeeds() {
        let loaded = load_session();
        assert!(!loaded.source.is_empty());
    }

    #[test]
    fn last_playlist_round_trips_json() {
        let remote = LastPlaylist::Remote {
            id: "PL123".into(),
            title: "Chill".into(),
        };
        let json = serde_json::to_string(&remote).unwrap();
        assert_eq!(serde_json::from_str::<LastPlaylist>(&json).unwrap(), remote);

        let local = LastPlaylist::Local {
            id: 42,
            title: "Local Mix".into(),
        };
        let json = serde_json::to_string(&local).unwrap();
        assert_eq!(serde_json::from_str::<LastPlaylist>(&json).unwrap(), local);
    }

    #[test]
    fn local_playlist_crud_in_memory() {
        let conn = Connection::open_in_memory().unwrap();
        ensure_local_playlist_schema(&conn).unwrap();

        let id = create_local_playlist_in(&conn, "  Roadtrip  ").unwrap();
        rename_local_playlist_in(&conn, id, "Chill Drive").unwrap();
        let title: String = conn
            .query_row("SELECT title FROM local_playlists WHERE id = ?1", [id], |r| r.get(0))
            .unwrap();
        assert_eq!(title, "Chill Drive");

        let song = |vid: &str| SongItem {
            video_id: vid.into(),
            title: format!("Title {vid}"),
            artists: "Artist".into(),
            ..SongItem::default()
        };

        assert!(add_track_to_local_playlist_in(&conn, id, &song("v1")).unwrap());
        assert!(!add_track_to_local_playlist_in(&conn, id, &song("v1")).unwrap());
        assert!(add_track_to_local_playlist_in(&conn, id, &song("v2")).unwrap());
        assert!(add_track_to_local_playlist_in(&conn, id, &song("v3")).unwrap());

        let rows = |c: &Connection| -> Vec<(i64, String)> {
            let mut stmt = c
                .prepare("SELECT id, video_id FROM local_playlist_tracks WHERE playlist_id = ?1 ORDER BY pos, id")
                .unwrap();
            stmt.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(|r| r.unwrap())
                .collect()
        };

        let r = rows(&conn);
        assert_eq!(r.len(), 3);
        // Move v3 before v1
        move_local_playlist_track_in(&conn, id, r[2].0, Some(r[0].0)).unwrap();
        let r2 = rows(&conn);
        assert_eq!(
            r2.iter().map(|x| x.1.as_str()).collect::<Vec<_>>(),
            vec!["v3", "v1", "v2"]
        );

        // Remove v1
        remove_track_from_local_playlist_in(&conn, id, r2[1].0).unwrap();
        let r3 = rows(&conn);
        assert_eq!(
            r3.iter().map(|x| x.1.as_str()).collect::<Vec<_>>(),
            vec!["v3", "v2"]
        );

        delete_local_playlist_in(&conn, id).unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM local_playlists", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }
}
