use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use innertube::{
    find_format, rustypipe_fallback, AudioQuality, Clients, InnerTube, Live, STREAM_FALLBACK_ORDER,
};
use tokio::sync::Mutex;

#[derive(Debug, Clone)]
pub struct ResolvedStream {
    pub url: String,
    pub headers: HashMap<String, String>,
    pub loudness_db: Option<f64>,
    pub live: bool,
    pub client: String,
}

#[derive(Clone)]
struct CachedEntry {
    stream: ResolvedStream,
    expires_at: Instant,
}

/// Pure-Rust stream resolver without any webview dependency.
///
/// Tries direct-URL InnerTube clients (`VISIONOS` first, then `MAIN_CLIENT` if it returns
/// an unobfuscated URL) and falls back to `rustypipe` if needed.
#[derive(Clone)]
pub struct StreamResolver {
    it: InnerTube,
    clients: Arc<Clients>,
    cache: Arc<Mutex<HashMap<String, CachedEntry>>>,
}

impl StreamResolver {
    pub fn new(it: InnerTube, clients: Arc<Clients>) -> Self {
        Self {
            it,
            clients,
            cache: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub async fn resolve(&self, video_id: &str) -> Result<ResolvedStream> {
        {
            let guard = self.cache.lock().await;
            if let Some(entry) = guard.get(video_id) {
                if Instant::now() < entry.expires_at {
                    return Ok(entry.stream.clone());
                }
            }
        }

        let mut last_err = None;

        // Try direct-URL fallback clients first (VISIONOS has no cipher/PoToken requirement).
        for key in STREAM_FALLBACK_ORDER {
            if key == "TVHTML5_SIMPLY" {
                // TVHTML5_SIMPLY requires cipher/PoToken which we don't run without a JS cipher harness.
                continue;
            }
            let Some(client) = self.clients.get(key) else {
                continue;
            };
            match self.it.player(client, video_id, None, None, None).await {
                Ok(resp) => {
                    if !resp.playability_status.is_ok() {
                        last_err = Some(format!("{key}: {}", resp.playability_status.status));
                        continue;
                    }
                    let loudness_db = resp
                        .player_config
                        .as_ref()
                        .and_then(|c| c.audio_config.as_ref())
                        .and_then(|a| a.loudness_db);

                    if let Live::Hls(master_url) = resp.live() {
                        let headers = self.headers_for(client);
                        let stream = ResolvedStream {
                            url: master_url.to_owned(),
                            headers,
                            loudness_db,
                            live: true,
                            client: key.to_owned(),
                        };
                        return Ok(stream);
                    }
                    if let Some(sd) = resp.streaming_data.as_ref() {
                        if let Some(fmt) = find_format(sd, AudioQuality::High) {
                            if let Some(url) = fmt.url.as_ref() {
                                let ttl = sd.expires_in_seconds.unwrap_or(1800).max(60) as u64;
                                let stream = ResolvedStream {
                                    url: url.clone(),
                                    headers: self.headers_for(client),
                                    loudness_db,
                                    live: false,
                                    client: key.to_owned(),
                                };
                                self.put_cache(video_id, &stream, ttl).await;
                                return Ok(stream);
                            }
                        }
                    }
                    last_err = Some(format!("{key}: no direct format url"));
                }
                Err(e) => {
                    last_err = Some(format!("{key}: {e}"));
                }
            }
        }

        // Last-ditch fallback: rustypipe (runs its own signature/botguard solver).
        match rustypipe_fallback::resolve(video_id, true).await {
            Ok(candidate) => {
                let stream = ResolvedStream {
                    url: candidate.url,
                    headers: HashMap::new(),
                    loudness_db: None,
                    live: false,
                    client: "rustypipe".to_owned(),
                };
                // Don't cache rustypipe URLs long-term since they may have tighter range/TTL behavior.
                Ok(stream)
            }
            Err(e) => Err(anyhow!(
                "failed to resolve {video_id}: {} (fallback: {e})",
                last_err.unwrap_or_else(|| "no client succeeded".into())
            )),
        }
    }

    async fn put_cache(&self, video_id: &str, stream: &ResolvedStream, ttl_secs: u64) {
        let margin = ttl_secs.saturating_sub(60).max(30);
        let mut guard = self.cache.lock().await;
        guard.insert(
            video_id.to_owned(),
            CachedEntry {
                stream: stream.clone(),
                expires_at: Instant::now() + Duration::from_secs(margin),
            },
        );
    }

    fn headers_for(&self, client: &innertube::YouTubeClient) -> HashMap<String, String> {
        let mut h = HashMap::new();
        h.insert("User-Agent".to_owned(), client.user_agent.clone());
        h
    }
}
