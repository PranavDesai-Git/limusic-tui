use std::time::Duration;

use innertube::{Clients, InnerTube, SongItem, LYRICS_TIMED_CLIENT, METADATA_CLIENT};
use serde::Deserialize;

const PROVIDER_TIMEOUT: Duration = Duration::from_secs(7);
const MATCH_TOLERANCE_SECS: f64 = 6.0;
const USER_AGENT: &str = concat!("limusic-tui/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LyricWord {
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub bg: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncedLine {
    pub text: String,
    pub time_ms: u64,
    pub end_time_ms: Option<u64>,
    pub words: Option<Vec<LyricWord>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LyricsData {
    Synced {
        lines: Vec<SyncedLine>,
        source: String,
        word_timed: bool,
    },
    Plain {
        lines: Vec<String>,
        footer: Option<String>,
        source: String,
    },
    Unavailable,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LrcLibTrack {
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    synced_lyrics: Option<String>,
    #[serde(default)]
    plain_lyrics: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UnisonAnswer {
    data: UnisonLyrics,
}

#[derive(Debug, Deserialize)]
struct UnisonLyrics {
    #[serde(default)]
    lyrics: String,
    #[serde(default)]
    format: String,
}

#[derive(Debug, Deserialize)]
struct Kpoe {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    metadata: KpoeMeta,
    #[serde(default)]
    lyrics: Vec<KpoeLine>,
}

#[derive(Debug, Default, Deserialize)]
struct KpoeMeta {
    #[serde(rename = "totalDuration")]
    total_duration: Option<String>,
}

#[derive(Debug, Deserialize)]
struct KpoeLine {
    time: f64,
    duration: f64,
    #[serde(default)]
    text: String,
    #[serde(default)]
    syllabus: Vec<KpoeSyllable>,
}

#[derive(Debug, Deserialize)]
struct KpoeSyllable {
    time: f64,
    duration: f64,
    #[serde(default)]
    text: String,
    #[serde(rename = "isBackground", default)]
    is_background: bool,
}

pub async fn fetch_lyrics(it: &InnerTube, clients: &Clients, song: &SongItem) -> LyricsData {
    let title = song.title.trim().to_owned();
    let artist = if let Some(first) = song.artist_runs.first() {
        first.text.trim().to_owned()
    } else {
        song.artists
            .split('•')
            .next()
            .unwrap_or(&song.artists)
            .trim()
            .to_owned()
    };
    let duration = song.duration.as_deref().and_then(parse_duration_str);
    let album = song.album.clone();

    let (unison, boidu, kpoe, yt, lrc) = tokio::join!(
        fetch_unison(&song.video_id),
        fetch_boidu(&title, &artist, album.as_deref(), duration),
        fetch_lyricsplus(&title, &artist, album.as_deref(), duration),
        fetch_youtube_lyrics(it, clients, &song.video_id),
        fetch_lrclib_lyrics(&title, &artist, duration),
    );

    let candidates = [unison, boidu, kpoe, yt, lrc];

    // 1. Word-timed synced lyrics win (variable-speed syllable/word fill!).
    for cand in candidates.iter().flatten() {
        if matches!(cand, LyricsData::Synced { word_timed: true, .. }) {
            return cand.clone();
        }
    }
    // 2. Line-synced lyrics (preferring YouTube Music / LRCLIB order).
    for cand in [
        candidates[3].as_ref(),
        candidates[4].as_ref(),
        candidates[2].as_ref(),
        candidates[0].as_ref(),
        candidates[1].as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        if matches!(cand, LyricsData::Synced { .. }) {
            return cand.clone();
        }
    }
    // 3. Plain lyrics fallback.
    for cand in candidates.iter().flatten() {
        if matches!(cand, LyricsData::Plain { .. }) {
            return cand.clone();
        }
    }

    LyricsData::Unavailable
}

fn http_client() -> Option<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(PROVIDER_TIMEOUT)
        .user_agent(USER_AGENT)
        .build()
        .ok()
}

async fn fetch_unison(video_id: &str) -> Option<LyricsData> {
    let client = http_client()?;
    let resp = client
        .get("https://unison.betterlyrics.org/lyrics")
        .query(&[("v", video_id)])
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let answer: UnisonAnswer = resp.json().await.ok()?;
    let text = answer.data.lyrics;
    if text.trim().is_empty() {
        return None;
    }
    if answer.data.format == "plain" {
        let lines: Vec<String> = text.lines().map(str::to_owned).collect();
        return (!lines.is_empty()).then(|| LyricsData::Plain {
            lines,
            footer: None,
            source: "Unison".to_owned(),
        });
    }
    synced_from_parsed("Unison", parse_lrc_or_ttml(&text))
}

async fn fetch_boidu(
    title: &str,
    artist: &str,
    album: Option<&str>,
    duration: Option<u64>,
) -> Option<LyricsData> {
    let d = duration.filter(|&d| d > 0)?;
    if title.is_empty() || artist.is_empty() {
        return None;
    }
    let client = http_client()?;
    let clean_title = search_title(title);
    let t = if clean_title.is_empty() {
        title
    } else {
        clean_title.as_str()
    };

    let d_str = d.to_string();
    let forms = if album.is_some() { 2 } else { 1 };
    let mut resp_val = serde_json::Value::Null;
    for al in [album, None].into_iter().take(forms) {
        let mut q = vec![("s", t), ("a", artist), ("d", d_str.as_str())];
        if let Some(a) = al {
            q.push(("al", a));
        }
        let r = client
            .get("https://lyrics-api.boidu.dev/getLyrics")
            .query(&q)
            .send()
            .await
            .ok()?;
        if r.status() == reqwest::StatusCode::UNAUTHORIZED {
            continue;
        }
        if !r.status().is_success() {
            return None;
        }
        resp_val = r.json().await.ok()?;
        break;
    }

    let raw = resp_val
        .get("ttml")
        .or_else(|| resp_val.get("syncedLyrics"))
        .or_else(|| resp_val.get("lyrics"))
        .or_else(|| resp_val.get("lrc"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())?;
    synced_from_parsed("Better Lyrics", parse_lrc_or_ttml(raw))
}

async fn fetch_lyricsplus(
    title: &str,
    artist: &str,
    album: Option<&str>,
    duration: Option<u64>,
) -> Option<LyricsData> {
    if title.is_empty() || artist.is_empty() {
        return None;
    }
    let client = http_client()?;
    let clean_title = search_title(title);
    let t = if clean_title.is_empty() {
        title
    } else {
        clean_title.as_str()
    };
    let mut q: Vec<(&str, String)> = vec![("title", t.to_owned()), ("artist", artist.to_owned())];
    if let Some(al) = album {
        q.push(("album", al.to_owned()));
    }
    if let Some(d) = duration.filter(|&d| d > 0) {
        q.push(("duration", d.to_string()));
    }
    let resp = client
        .get("https://lyricsplus.binimum.org/v2/lyrics/get")
        .query(&q)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let kpoe: Kpoe = resp.json().await.ok()?;
    let theirs = kpoe
        .metadata
        .total_duration
        .as_deref()
        .and_then(parse_ttml_time);
    if let (Some(a), Some(b)) = (duration.filter(|&d| d > 0), theirs) {
        if (a as f64 - b as f64 / 1000.0).abs() > MATCH_TOLERANCE_SECS {
            return None;
        }
    }
    let is_word = kpoe.kind == "Word";
    let lines: Vec<SyncedLine> = kpoe
        .lyrics
        .into_iter()
        .map(|l| {
            let words = (is_word && !l.syllabus.is_empty()).then(|| {
                l.syllabus
                    .iter()
                    .map(|w| LyricWord {
                        text: w.text.clone(),
                        start_ms: w.time.max(0.0) as u64,
                        end_ms: (w.time + w.duration).max(0.0) as u64,
                        bg: w.is_background,
                    })
                    .collect()
            });
            SyncedLine {
                text: l.text,
                time_ms: l.time.max(0.0) as u64,
                end_time_ms: Some((l.time + l.duration).max(0.0) as u64),
                words,
            }
        })
        .collect();
    synced_from_parsed("LyricsPlus", lines)
}

async fn fetch_youtube_lyrics(
    it: &InnerTube,
    clients: &Clients,
    video_id: &str,
) -> Option<LyricsData> {
    let meta_client = clients.get(METADATA_CLIENT)?;
    let next = it.next(meta_client, Some(video_id), None).await.ok()?;
    let browse_id = next.lyrics_browse_id?;

    if let Some(timed_client) = clients.get(LYRICS_TIMED_CLIENT) {
        if let Ok(raw_lines) = it.lyrics_timed(timed_client, &browse_id).await {
            if !raw_lines.is_empty() {
                let lines = raw_lines
                    .into_iter()
                    .map(|l| SyncedLine {
                        text: l.text,
                        time_ms: l.time_ms,
                        end_time_ms: None,
                        words: None,
                    })
                    .collect();
                return Some(LyricsData::Synced {
                    lines,
                    source: "YouTube Music".to_owned(),
                    word_timed: false,
                });
            }
        }
    }

    if let Ok(Some(plain)) = it.lyrics_plain(meta_client, &browse_id).await {
        let lines: Vec<String> = plain.text.lines().map(str::to_owned).collect();
        if !lines.is_empty() {
            return Some(LyricsData::Plain {
                lines,
                footer: plain.footer,
                source: "YouTube Music".to_owned(),
            });
        }
    }

    None
}

async fn fetch_lrclib_lyrics(
    title: &str,
    artist: &str,
    duration: Option<u64>,
) -> Option<LyricsData> {
    if title.is_empty() {
        return None;
    }
    let client = http_client()?;

    if !artist.is_empty() {
        let mut req = client
            .get("https://lrclib.net/api/get")
            .query(&[("track_name", title), ("artist_name", artist)]);
        if let Some(secs) = duration {
            req = req.query(&[("duration", &secs.to_string())]);
        }
        if let Ok(resp) = req.send().await {
            if resp.status().is_success() {
                if let Ok(hit) = resp.json::<LrcLibTrack>().await {
                    if let Some(data) = lrclib_to_lyrics(hit) {
                        return Some(data);
                    }
                }
            }
        }
    }

    let clean = search_title(title);
    let q_title = if clean.is_empty() { title } else { clean.as_str() };
    let query = if artist.is_empty() {
        q_title.to_owned()
    } else {
        format!("{q_title} {artist}")
    };
    let resp = client
        .get("https://lrclib.net/api/search")
        .query(&[("q", query.as_str())])
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let hits: Vec<LrcLibTrack> = resp.json().await.ok()?;
    let best = hits.into_iter().find(|h| {
        let dur_ok = match (duration, h.duration) {
            (Some(want), Some(got)) => (want as f64 - got).abs() <= MATCH_TOLERANCE_SECS,
            _ => true,
        };
        dur_ok && (h.synced_lyrics.is_some() || h.plain_lyrics.is_some())
    })?;

    lrclib_to_lyrics(best)
}

fn lrclib_to_lyrics(hit: LrcLibTrack) -> Option<LyricsData> {
    if let Some(synced) = hit.synced_lyrics {
        if let Some(data) = synced_from_parsed("LRCLIB", parse_elrc(&synced)) {
            return Some(data);
        }
    }
    if let Some(plain) = hit.plain_lyrics {
        let lines: Vec<String> = plain.lines().map(str::to_owned).collect();
        if !lines.is_empty() {
            return Some(LyricsData::Plain {
                lines,
                footer: None,
                source: "LRCLIB".to_owned(),
            });
        }
    }
    None
}

fn synced_from_parsed(source: &str, mut lines: Vec<SyncedLine>) -> Option<LyricsData> {
    if lines.is_empty() {
        return None;
    }
    lines.sort_by_key(|l| l.time_ms);
    let word_timed = lines.iter().any(|l| l.words.as_ref().is_some_and(|w| !w.is_empty()));
    Some(LyricsData::Synced {
        lines,
        source: source.to_owned(),
        word_timed,
    })
}

fn search_title(title: &str) -> String {
    let title = title.split('|').next().unwrap_or_default();
    let mut depth = 0u32;
    let mut out = String::new();
    for c in title.chars() {
        match c {
            '(' | '[' | '【' | '（' => depth += 1,
            ')' | ']' | '】' | '）' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn parse_duration_str(s: &str) -> Option<u64> {
    let parts: Vec<u64> = s
        .trim()
        .split(':')
        .map(|p| p.trim().parse::<u64>().ok())
        .collect::<Option<Vec<_>>>()?;
    match parts.as_slice() {
        [m, s] => Some(m * 60 + s),
        [h, m, s] => Some(h * 3600 + m * 60 + s),
        _ => None,
    }
}

pub fn parse_lrc_or_ttml(text: &str) -> Vec<SyncedLine> {
    let trimmed = text.trim();
    if trimmed.starts_with('<') || trimmed.contains("<p ") || trimmed.contains("<tt") {
        let ttml = parse_ttml(trimmed);
        if !ttml.is_empty() {
            return ttml;
        }
    }
    parse_elrc(text)
}

pub fn parse_lrc(lrc: &str) -> Vec<SyncedLine> {
    let mut out = Vec::new();
    for raw_line in lrc.lines() {
        let mut rest = raw_line.trim();
        let mut stamps = Vec::new();
        while let Some(after_open) = rest.strip_prefix('[') {
            let Some((tag, after_close)) = after_open.split_once(']') else {
                break;
            };
            if let Some(ms) = parse_lrc_timestamp(tag) {
                stamps.push(ms);
                rest = after_close.trim_start();
            } else {
                break;
            }
        }
        if stamps.is_empty() {
            continue;
        }
        let text = rest.trim().to_owned();
        for time_ms in stamps {
            out.push(SyncedLine {
                text: text.clone(),
                time_ms,
                end_time_ms: None,
                words: None,
            });
        }
    }
    out.sort_by_key(|l| l.time_ms);
    out
}

pub fn parse_elrc(lrc: &str) -> Vec<SyncedLine> {
    const LAST_WORD_MAX_MS: u64 = 3000;
    let mut lines = parse_lrc(lrc);
    for line in &mut lines {
        if !line.text.contains('<') {
            continue;
        }
        let mut runs: Vec<(u64, String)> = vec![(line.time_ms, String::new())];
        let mut rest = line.text.as_str();
        while let Some(open) = rest.find('<') {
            runs.last_mut().unwrap().1.push_str(&rest[..open]);
            let after = &rest[open + 1..];
            let tag = after
                .find('>')
                .and_then(|end| Some((end, parse_lrc_timestamp(&after[..end])?)));
            match tag {
                Some((end, ms)) => {
                    runs.push((ms, String::new()));
                    rest = &after[end + 1..];
                }
                None => {
                    runs.last_mut().unwrap().1.push('<');
                    rest = after;
                }
            }
        }
        runs.last_mut().unwrap().1.push_str(rest);
        if runs.len() == 1 {
            continue;
        }
        let words: Vec<LyricWord> = runs
            .iter()
            .enumerate()
            .filter(|(_, (_, text))| !text.is_empty())
            .map(|(i, (ms, text))| LyricWord {
                text: text.clone(),
                start_ms: *ms,
                end_ms: runs.get(i + 1).map_or(u64::MAX, |r| r.0),
                bg: false,
            })
            .collect();
        line.text = words
            .iter()
            .map(|w| w.text.as_str())
            .collect::<String>()
            .trim()
            .to_owned();
        line.words = (!words.is_empty()).then_some(words);
    }
    for i in 0..lines.len() {
        let next = lines.get(i + 1).map_or(u64::MAX, |l| l.time_ms);
        if let Some(w) = lines[i].words.as_mut().and_then(|w| w.last_mut()) {
            if w.end_ms == u64::MAX {
                w.end_ms = next.min(w.start_ms + LAST_WORD_MAX_MS).max(w.start_ms);
            }
        }
    }
    lines
}

fn parse_ttml(xml: &str) -> Vec<SyncedLine> {
    let mut lines = Vec::new();
    let mut pos = 0;
    while let Some(p_start) = xml[pos..].find("<p") {
        let abs_p_start = pos + p_start;
        let Some(p_tag_end) = xml[abs_p_start..].find('>') else {
            break;
        };
        let abs_p_tag_end = abs_p_start + p_tag_end;
        let p_tag_str = &xml[abs_p_start..abs_p_tag_end + 1];

        let Some(p_close) = xml[abs_p_tag_end..].find("</p>") else {
            break;
        };
        let abs_p_close = abs_p_tag_end + p_close;
        let inner_str = &xml[abs_p_tag_end + 1..abs_p_close];
        pos = abs_p_close + 4;

        let Some(line_begin) = parse_xml_attr(p_tag_str, "begin").and_then(|s| parse_ttml_time(&s))
        else {
            continue;
        };
        let line_end = parse_xml_attr(p_tag_str, "end").and_then(|s| parse_ttml_time(&s));
        let (full_text, words) = parse_ttml_spans(inner_str, Some(line_begin), line_end);

        if !full_text.is_empty() {
            lines.push(SyncedLine {
                text: full_text,
                time_ms: line_begin,
                end_time_ms: line_end,
                words,
            });
        }
    }
    lines.sort_by_key(|l| l.time_ms);
    lines
}

fn parse_ttml_spans(
    inner_str: &str,
    line_begin: Option<u64>,
    line_end: Option<u64>,
) -> (String, Option<Vec<LyricWord>>) {
    let mut words: Vec<LyricWord> = Vec::new();
    let mut span_pos = 0;
    let mut plain_text_buf = String::new();
    let mut in_bg = false;
    let mut prefix = String::new();

    while let Some(s_start) = inner_str[span_pos..].find("<span") {
        let abs_s_start = span_pos + s_start;
        let Some(s_tag_end) = inner_str[abs_s_start..].find('>') else {
            break;
        };
        let abs_s_tag_end = abs_s_start + s_tag_end;
        let s_tag_str = &inner_str[abs_s_start..abs_s_tag_end + 1];

        let between = &inner_str[span_pos..abs_s_start];
        in_bg &= !between.contains("</span>");
        let before = strip_xml_tags(between);
        if !before.is_empty() {
            plain_text_buf.push_str(&before);
            match words.last_mut() {
                Some(last_w) if !in_bg || last_w.bg => last_w.text.push_str(&before),
                _ => prefix.push_str(&before),
            }
        }

        let Some(s_close) = inner_str[abs_s_tag_end..].find("</span>") else {
            break;
        };
        let abs_s_close = abs_s_tag_end + s_close;
        let content = &inner_str[abs_s_tag_end + 1..abs_s_close];
        let bg = in_bg || parse_xml_attr(s_tag_str, "role").as_deref() == Some("x-bg");
        if bg && !in_bg && content.contains("<span") {
            in_bg = true;
            span_pos = abs_s_tag_end + 1;
            continue;
        }
        let w_text = strip_xml_tags(content);
        let w_begin = parse_xml_attr(s_tag_str, "begin")
            .and_then(|s| parse_ttml_time(&s))
            .or(line_begin);
        let w_end = parse_xml_attr(s_tag_str, "end")
            .and_then(|s| parse_ttml_time(&s))
            .or(line_end);

        if let (Some(b), Some(e)) = (w_begin, w_end) {
            if !w_text.is_empty() {
                let text = std::mem::take(&mut prefix).trim_start().to_owned() + &w_text;
                words.push(LyricWord {
                    text,
                    start_ms: b,
                    end_ms: e,
                    bg,
                });
            }
        }
        plain_text_buf.push_str(&w_text);
        span_pos = abs_s_close + 7;
    }

    if span_pos < inner_str.len() {
        let rest = strip_xml_tags(&inner_str[span_pos..]);
        plain_text_buf.push_str(&rest);
        if let Some(last_w) = words.last_mut() {
            last_w.text.push_str(rest.trim_end());
        }
    }

    (
        plain_text_buf.trim().to_string(),
        (!words.is_empty()).then_some(words),
    )
}

fn parse_ttml_time(s: &str) -> Option<u64> {
    let s = s.trim();
    if let Some(rest) = s.strip_suffix("ms") {
        return rest.parse::<u64>().ok();
    }
    if let Some(rest) = s.strip_suffix('s') {
        let secs: f64 = rest.parse().ok()?;
        return Some((secs * 1000.0) as u64);
    }
    if s.contains(':') {
        let parts: Vec<&str> = s.split(':').collect();
        return match parts.as_slice() {
            [h, m, s] => {
                let h: u64 = h.parse().ok()?;
                let m: u64 = m.parse().ok()?;
                let secs: f64 = s.parse().ok()?;
                Some((h * 3600 + m * 60) * 1000 + (secs * 1000.0) as u64)
            }
            [m, s] => {
                let m: u64 = m.parse().ok()?;
                let secs: f64 = s.parse().ok()?;
                Some(m * 60 * 1000 + (secs * 1000.0) as u64)
            }
            _ => None,
        };
    }
    let secs: f64 = s.parse().ok()?;
    Some((secs * 1000.0) as u64)
}

fn parse_xml_attr(tag: &str, attr: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let pattern = format!("{attr}={quote}");
        if let Some(idx) = tag.find(&pattern) {
            let start = idx + pattern.len();
            let end = tag[start..].find(quote)?;
            return Some(tag[start..start + end].to_owned());
        }
    }
    None
}

fn strip_xml_tags(s: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in s.chars() {
        if c == '<' {
            in_tag = true;
        } else if c == '>' {
            in_tag = false;
        } else if !in_tag {
            out.push(c);
        }
    }
    decode_xml_entities(&out)
}

fn decode_xml_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let decoded = rest.bytes().take(11).position(|b| b == b';').and_then(|end| {
            let c = match &rest[1..end] {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                n => {
                    let n = n.strip_prefix('#')?;
                    let code = match n.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => n.parse().ok()?,
                    };
                    char::from_u32(code)?
                }
            };
            Some((c, end))
        });
        match decoded {
            Some((c, end)) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn parse_lrc_timestamp(tag: &str) -> Option<u64> {
    let (mins_str, sec_part) = tag.split_once(':')?;
    let mins: u64 = mins_str.trim().parse().ok()?;
    let (secs_str, frac_ms) = match sec_part.split_once('.') {
        Some((s, f)) => {
            let f_trimmed = f.trim();
            let val: u64 = f_trimmed.parse().ok()?;
            let ms = match f_trimmed.len() {
                1 => val * 100,
                2 => val * 10,
                3 => val,
                _ => return None,
            };
            (s, ms)
        }
        None => (sec_part, 0),
    };
    let secs: u64 = secs_str.trim().parse().ok()?;
    Some((mins * 60 + secs) * 1000 + frac_ms)
}

/// Index of the lyric line currently active at `pos_ms`.
pub fn active_lyric_index(lines: &[SyncedLine], pos_ms: i64) -> Option<usize> {
    if lines.is_empty() || pos_ms < 0 {
        return None;
    }
    let pos = pos_ms as u64;
    let idx = lines.partition_point(|l| l.time_ms <= pos);
    idx.checked_sub(1)
}

/// Synthesize cadence-weighted word timings when a line only has line-level cues: longer words and
/// trailing punctuation pauses get proportionally more time than short filler words.
pub fn synthesize_line_words(text: &str, start_ms: u64, end_ms: u64) -> Vec<LyricWord> {
    let span = end_ms.saturating_sub(start_ms).max(300);
    let mut tokens = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        cur.push(ch);
        if ch.is_whitespace() && !cur.trim().is_empty() {
            tokens.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    if tokens.is_empty() {
        return Vec::new();
    }

    let weights: Vec<f64> = tokens
        .iter()
        .map(|tok| {
            let trimmed = tok.trim();
            let letters = trimmed.chars().filter(|c| c.is_alphanumeric()).count().max(1) as f64;
            let pause = if trimmed.ends_with([',', ';', '—', '–']) {
                2.0
            } else if trimmed.ends_with(['.', '!', '?', ')']) {
                3.0
            } else {
                0.0
            };
            letters + 1.5 + pause
        })
        .collect();
    let total_w: f64 = weights.iter().sum::<f64>().max(1.0);

    let mut out = Vec::with_capacity(tokens.len());
    let mut acc = 0.0;
    for (tok, w) in tokens.into_iter().zip(weights) {
        let s = start_ms + ((acc / total_w) * span as f64).round() as u64;
        acc += w;
        let e = start_ms + ((acc / total_w) * span as f64).round() as u64;
        out.push(LyricWord {
            text: tok,
            start_ms: s,
            end_ms: e.max(s + 1),
            bg: false,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lrc_lines_and_multi_tags() {
        let lrc = "\
[ti:Espresso]
[00:10.50] Now he's thinkin' 'bout me
[00:14.250][01:05.00] That's that me espresso
";
        let lines = parse_lrc(lrc);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].time_ms, 10_500);
        assert_eq!(lines[0].text, "Now he's thinkin' 'bout me");
        assert_eq!(lines[1].time_ms, 14_250);
        assert_eq!(lines[2].time_ms, 65_000);
        assert_eq!(lines[1].text, lines[2].text);
    }

    #[test]
    fn parses_enhanced_lrc_word_timings() {
        let elrc = "[00:10.00]<00:10.00>That's <00:10.30>that <00:10.60>me <00:11.00>espresso <00:12.50>";
        let lines = parse_elrc(elrc);
        let words = lines[0].words.as_ref().unwrap();
        assert_eq!(words.len(), 4);
        assert_eq!(words[0].text, "That's ");
        assert_eq!((words[0].start_ms, words[0].end_ms), (10_000, 10_300));
        assert_eq!(words[3].text, "espresso ");
        assert_eq!((words[3].start_ms, words[3].end_ms), (11_000, 12_500));
    }

    #[test]
    fn parses_ttml_word_timings_and_entities() {
        let xml = r#"<tt><body><div><p begin="1.0" end="4.0"><span begin="1.0" end="1.4">I&apos;m</span> <span begin="1.5" end="3.5">espresso</span></p></div></body></tt>"#;
        let lines = parse_ttml(xml);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "I'm espresso");
        let words = lines[0].words.as_ref().unwrap();
        assert_eq!(words[0].text, "I'm ");
        assert_eq!((words[0].start_ms, words[0].end_ms), (1000, 1400));
        assert_eq!(words[1].text, "espresso");
        assert_eq!((words[1].start_ms, words[1].end_ms), (1500, 3500));
    }

    #[test]
    fn parses_duration_formats() {
        assert_eq!(parse_duration_str("2:55"), Some(175));
        assert_eq!(parse_duration_str("1:02:03"), Some(3723));
        assert_eq!(parse_duration_str("bad"), None);
    }

    #[test]
    fn active_index_tracks_position() {
        let mk = |time_ms| SyncedLine {
            text: "x".into(),
            time_ms,
            end_time_ms: None,
            words: None,
        };
        let lines = vec![mk(1000), mk(3000), mk(6000)];
        assert_eq!(active_lyric_index(&lines, 500), None);
        assert_eq!(active_lyric_index(&lines, 1000), Some(0));
        assert_eq!(active_lyric_index(&lines, 2999), Some(0));
        assert_eq!(active_lyric_index(&lines, 3000), Some(1));
        assert_eq!(active_lyric_index(&lines, 9000), Some(2));
    }

    #[test]
    fn synthesize_line_words_gives_longer_words_more_time() {
        let words = synthesize_line_words("me espresso,", 1000, 3000);
        assert_eq!(words.len(), 2);
        let d0 = words[0].end_ms - words[0].start_ms;
        let d1 = words[1].end_ms - words[1].start_ms;
        assert!(d1 > d0);
    }
}
