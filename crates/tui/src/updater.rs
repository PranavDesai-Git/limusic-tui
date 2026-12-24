use std::cmp::Ordering;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedSender;

use crate::app::BgEvent;

pub const REPO_OWNER: &str = "PranavDesai-Git";
pub const REPO_NAME: &str = "limusic-tui";
pub const REPO_GIT_URL: &str = "https://github.com/PranavDesai-Git/limusic-tui";
pub const CURRENT_VERSION: &str = env!("LIMUSIC_VERSION");
pub const GIT_SHA: &str = env!("LIMUSIC_GIT_SHA");

const HTTP_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateNotice {
    /// Prebuilt release was downloaded, verified, and atomically staged on disk.
    AutoApplied { version: String },
    /// Prebuilt release exists, but current_exe() requires elevated permissions (e.g. /usr/local/bin).
    NeedsElevation { version: String },
    /// Release exists with no matching prebuilt asset for this OS/arch.
    ManualAvailable { version: String },
    /// Newer commit exists on `master` (for cargo-installed users / before first release).
    SourceAvailable { short_sha: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AvailableUpdate {
    Release {
        version: String,
        asset_url: Option<String>,
        sha256: Option<String>,
        sha256_url: Option<String>,
    },
    SourceCommit {
        sha: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TuiConfig {
    #[serde(default = "default_true")]
    auto_update: bool,
}

fn default_true() -> bool {
    true
}

impl Default for TuiConfig {
    fn default() -> Self {
        Self { auto_update: true }
    }
}

fn config_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("limusic-tui"))
}

pub fn auto_update_enabled() -> bool {
    let Some(path) = config_dir().map(|d| d.join("config.json")) else {
        return true;
    };
    let Ok(contents) = std::fs::read_to_string(path) else {
        return true;
    };
    serde_json::from_str::<TuiConfig>(&contents)
        .map(|c| c.auto_update)
        .unwrap_or(true)
}

pub fn version_banner() -> String {
    if GIT_SHA.is_empty() {
        format!("limusic-tui {CURRENT_VERSION}")
    } else {
        let short = &GIT_SHA[..GIT_SHA.len().min(7)];
        format!("limusic-tui {CURRENT_VERSION} ({short})")
    }
}

pub fn spawn_startup_check(tx: UnboundedSender<BgEvent>, skip: bool) {
    cleanup_old_exe();
    if skip || !auto_update_enabled() {
        return;
    }
    tokio::spawn(async move {
        let Ok(Some(update)) = check_for_update().await else {
            return;
        };
        match update {
            AvailableUpdate::Release {
                version,
                asset_url: Some(url),
                sha256,
                sha256_url,
            } => {
                if current_exe_writable() {
                    if apply_release_update(&url, sha256.as_deref(), sha256_url.as_deref())
                        .await
                        .is_ok()
                    {
                        let _ = tx.send(BgEvent::UpdateNotice(UpdateNotice::AutoApplied {
                            version,
                        }));
                    }
                } else {
                    let _ = tx.send(BgEvent::UpdateNotice(UpdateNotice::NeedsElevation {
                        version,
                    }));
                }
            }
            AvailableUpdate::Release {
                version,
                asset_url: None,
                ..
            } => {
                let _ = tx.send(BgEvent::UpdateNotice(UpdateNotice::ManualAvailable {
                    version,
                }));
            }
            AvailableUpdate::SourceCommit { sha } => {
                let short_sha = sha[..sha.len().min(7)].to_owned();
                let _ = tx.send(BgEvent::UpdateNotice(UpdateNotice::SourceAvailable {
                    short_sha,
                }));
            }
        }
    });
}

pub async fn run_cli_update() -> anyhow::Result<()> {
    println!("Current: {}", version_banner());
    println!("Checking GitHub for updates...");

    match check_for_update().await.map_err(|e| anyhow::anyhow!(e))? {
        None => {
            println!("Already up to date.");
            Ok(())
        }
        Some(AvailableUpdate::Release {
            version,
            asset_url: Some(url),
            sha256,
            sha256_url,
        }) => {
            println!("Downloading v{version}...");
            apply_release_update(&url, sha256.as_deref(), sha256_url.as_deref())
                .await
                .map_err(|e| anyhow::anyhow!(e))?;
            println!("Updated to v{version}!");
            Ok(())
        }
        Some(AvailableUpdate::Release {
            version,
            asset_url: None,
            ..
        }) => {
            println!("Release v{version} has no prebuilt archive for this target; updating via cargo...");
            run_cargo_install_update()
        }
        Some(AvailableUpdate::SourceCommit { sha }) => {
            let short = &sha[..sha.len().min(7)];
            println!("Newer commit available on master ({short}); updating via cargo...");
            run_cargo_install_update()
        }
    }
}

pub fn run_cargo_install_update() -> anyhow::Result<()> {
    #[cfg(windows)]
    let moved_old = move_running_exe_aside();

    let status = std::process::Command::new("cargo")
        .args(["install", "--git", REPO_GIT_URL, "--force"])
        .status()
        .map_err(|e| anyhow::anyhow!("failed to run cargo: {e}"))?;
    if !status.success() {
        #[cfg(windows)]
        if let Some((exe, old)) = moved_old {
            if !exe.exists() {
                let _ = std::fs::rename(old, exe);
            }
        }
        anyhow::bail!("cargo install exited with {status}");
    }
    Ok(())
}

pub fn release_asset_name() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("limusic-tui-linux-x86_64.tar.gz"),
        ("linux", "aarch64") => Some("limusic-tui-linux-aarch64.tar.gz"),
        ("macos", "aarch64") => Some("limusic-tui-macos-aarch64.tar.gz"),
        ("macos", "x86_64") => Some("limusic-tui-macos-x86_64.tar.gz"),
        ("windows", "x86_64") => Some("limusic-tui-windows-x86_64.tar.gz"),
        ("windows", "aarch64") => Some("limusic-tui-windows-aarch64.tar.gz"),
        _ => None,
    }
}

const BINARY_NAME: &str = if cfg!(windows) {
    "limusic-tui.exe"
} else {
    "limusic-tui"
};

fn build_http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(HTTP_TIMEOUT)
        .user_agent(format!("limusic-tui/{CURRENT_VERSION}"))
        .build()
        .map_err(|e| e.to_string())
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    target_commitish: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

pub async fn check_for_update() -> Result<Option<AvailableUpdate>, String> {
    let client = build_http_client()?;
    let rel_url =
        format!("https://api.github.com/repos/{REPO_OWNER}/{REPO_NAME}/releases/latest");
    let resp = client.get(&rel_url).send().await.map_err(|e| e.to_string())?;

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return check_master_commit(&client).await;
    }
    if !resp.status().is_success() {
        return Err(format!("GitHub API returned {}", resp.status()));
    }

    let rel: GhRelease = resp.json().await.map_err(|e| e.to_string())?;
    if rel.draft || rel.prerelease {
        return Ok(None);
    }
    if !GIT_SHA.is_empty() && rel.target_commitish == GIT_SHA {
        return Ok(None);
    }
    let clean_version = rel.tag_name.trim_start_matches('v').to_owned();
    let Some(remote_ver) = SemVer::parse(&clean_version) else {
        return Err(format!("Unrecognized release tag: {}", rel.tag_name));
    };
    let Some(local_ver) = SemVer::parse(CURRENT_VERSION) else {
        return Ok(None);
    };
    if remote_ver <= local_ver {
        return Ok(None);
    }

    let target_name = release_asset_name();
    let asset = target_name.and_then(|name| rel.assets.iter().find(|a| a.name == name));
    let sha_asset = target_name.and_then(|name| {
        let sha_name = format!("{name}.sha256");
        rel.assets.iter().find(|a| a.name == sha_name)
    });
    let inline_sha = asset
        .and_then(|a| a.digest.as_deref())
        .and_then(|d| d.strip_prefix("sha256:"))
        .map(str::to_owned);

    Ok(Some(AvailableUpdate::Release {
        version: clean_version,
        asset_url: asset.map(|a| a.browser_download_url.clone()),
        sha256: inline_sha,
        sha256_url: sha_asset.map(|a| a.browser_download_url.clone()),
    }))
}

async fn check_master_commit(client: &reqwest::Client) -> Result<Option<AvailableUpdate>, String> {
    if GIT_SHA.is_empty() {
        return Ok(None);
    }
    let url = format!("https://api.github.com/repos/{REPO_OWNER}/{REPO_NAME}/commits/master");
    let resp = client
        .get(&url)
        .header("Accept", "application/vnd.github.sha")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Ok(None);
    }
    let remote_sha = resp.text().await.map_err(|e| e.to_string())?;
    let remote_sha = remote_sha.trim();
    if remote_sha.len() >= 7 && remote_sha != GIT_SHA {
        Ok(Some(AvailableUpdate::SourceCommit {
            sha: remote_sha.to_owned(),
        }))
    } else {
        Ok(None)
    }
}

pub async fn apply_release_update(
    url: &str,
    inline_sha256: Option<&str>,
    sha256_url: Option<&str>,
) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .user_agent(format!("limusic-tui/{CURRENT_VERSION}"))
        .build()
        .map_err(|e| e.to_string())?;

    let expected_sha = if let Some(h) = inline_sha256 {
        Some(h.to_ascii_lowercase())
    } else if let Some(surl) = sha256_url {
        let resp = client.get(surl).send().await.map_err(|e| e.to_string())?;
        if resp.status().is_success() {
            let text = resp.text().await.map_err(|e| e.to_string())?;
            text.split_whitespace()
                .next()
                .map(|s| s.to_ascii_lowercase())
        } else {
            None
        }
    } else {
        None
    };

    let bytes = client
        .get(url)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?
        .bytes()
        .await
        .map_err(|e| e.to_string())?;

    if let Some(expected) = expected_sha {
        let actual = sha256_hex(&bytes);
        if actual != expected {
            return Err(format!(
                "SHA-256 checksum mismatch (expected {expected}, got {actual})"
            ));
        }
    }

    let binary = extract_binary_from_tar_gz(&bytes, BINARY_NAME)?;
    replace_current_exe(&binary)
}

fn old_exe_path(exe: &Path) -> PathBuf {
    let mut os = exe.as_os_str().to_os_string();
    os.push(".old");
    PathBuf::from(os)
}

fn cleanup_old_exe() {
    if let Ok(exe) = std::env::current_exe() {
        let old = old_exe_path(&exe);
        if old.exists() {
            let _ = std::fs::remove_file(old);
        }
    }
}

#[cfg(windows)]
fn move_running_exe_aside() -> Option<(PathBuf, PathBuf)> {
    let exe = std::env::current_exe().ok()?;
    let old = old_exe_path(&exe);
    let _ = std::fs::remove_file(&old);
    std::fs::rename(&exe, &old).ok()?;
    Some((exe, old))
}

fn permission_hint(path: &Path) -> String {
    if cfg!(windows) {
        format!(
            "Permission denied writing to {} — run as Administrator: limusic-tui --update",
            path.display()
        )
    } else {
        format!(
            "Permission denied writing to {} — run: sudo limusic-tui --update",
            path.display()
        )
    }
}

fn current_exe_writable() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Some(dir) = exe.parent() else {
        return false;
    };
    let probe = dir.join(format!(".limusic-tui.probe.{}", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn replace_current_exe(binary: &[u8]) -> Result<(), String> {
    let exe_path = std::env::current_exe().map_err(|e| e.to_string())?;
    let parent = exe_path
        .parent()
        .ok_or_else(|| "executable has no parent directory".to_owned())?;
    let tmp_path = parent.join(format!(".limusic-tui.update.{}", std::process::id()));

    {
        use std::io::Write;
        let mut f = std::fs::File::create(&tmp_path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                permission_hint(parent)
            } else {
                e.to_string()
            }
        })?;
        f.write_all(binary).map_err(|e| {
            let _ = std::fs::remove_file(&tmp_path);
            e.to_string()
        })?;
        f.sync_all().map_err(|e| {
            let _ = std::fs::remove_file(&tmp_path);
            e.to_string()
        })?;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(&tmp_path, perms).map_err(|e| {
            let _ = std::fs::remove_file(&tmp_path);
            e.to_string()
        })?;
    }

    #[cfg(windows)]
    {
        let old_path = old_exe_path(&exe_path);
        let _ = std::fs::remove_file(&old_path);
        std::fs::rename(&exe_path, &old_path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp_path);
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                permission_hint(&exe_path)
            } else {
                e.to_string()
            }
        })?;
        if let Err(e) = std::fs::rename(&tmp_path, &exe_path) {
            let _ = std::fs::rename(&old_path, &exe_path);
            let _ = std::fs::remove_file(&tmp_path);
            return Err(if e.kind() == std::io::ErrorKind::PermissionDenied {
                permission_hint(&exe_path)
            } else {
                e.to_string()
            });
        }
        return Ok(());
    }

    #[cfg(not(windows))]
    {
        std::fs::rename(&tmp_path, &exe_path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp_path);
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                permission_hint(&exe_path)
            } else {
                e.to_string()
            }
        })?;
        Ok(())
    }
}

/// Restart the current process into the updated binary on disk.
pub fn restart_into_current_exe() -> anyhow::Result<()> {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from(BINARY_NAME));
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = std::process::Command::new(exe).args(args).exec();
        Err(err.into())
    }
    #[cfg(not(unix))]
    {
        let status = std::process::Command::new(exe).args(args).status()?;
        if !status.success() {
            anyhow::bail!("restarted process exited with {status}");
        }
        Ok(())
    }
}

pub fn extract_binary_from_tar_gz(archive: &[u8], target_name: &str) -> Result<Vec<u8>, String> {
    let mut gz = GzDecoder::new(archive);
    let mut tar_bytes = Vec::new();
    gz.read_to_end(&mut tar_bytes)
        .map_err(|e| format!("failed to decompress release archive: {e}"))?;

    let mut offset = 0;
    while offset + 512 <= tar_bytes.len() {
        let hdr = &tar_bytes[offset..offset + 512];
        offset += 512;
        if hdr.iter().all(|&b| b == 0) {
            break;
        }
        let name_end = hdr[..100].iter().position(|&b| b == 0).unwrap_or(100);
        let name = std::str::from_utf8(&hdr[..name_end]).unwrap_or("");
        let size_str = std::str::from_utf8(&hdr[124..136])
            .unwrap_or("")
            .trim_matches(|c: char| c == '\0' || c == ' ');
        let size = usize::from_str_radix(size_str, 8)
            .map_err(|_| "invalid tar entry size".to_owned())?;
        let typeflag = hdr[156];
        let is_regular = typeflag == b'0' || typeflag == 0;

        let padded = (size + 511) & !511;
        if offset + size > tar_bytes.len() {
            return Err("truncated tar archive".to_owned());
        }
        if is_regular {
            let base = Path::new(name)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(name);
            if base == target_name {
                return Ok(tar_bytes[offset..offset + size].to_vec());
            }
        }
        offset = (offset + padded).min(tar_bytes.len());
    }
    Err(format!("'{target_name}' not found inside release archive"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<Vec<PreIdent>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreIdent {
    Num(u64),
    Str(String),
}

impl Ord for PreIdent {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Num(a), Self::Num(b)) => a.cmp(b),
            (Self::Num(_), Self::Str(_)) => Ordering::Less,
            (Self::Str(_), Self::Num(_)) => Ordering::Greater,
            (Self::Str(a), Self::Str(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreIdent {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl SemVer {
    pub fn parse(input: &str) -> Option<Self> {
        let s = input.trim().trim_start_matches('v');
        let s = s.split('+').next()?;
        let (core, pre_str) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (s, None),
        };
        let mut parts = core.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        let pre = pre_str.map(|p| {
            p.split('.')
                .map(|ident| match ident.parse::<u64>() {
                    Ok(n) => PreIdent::Num(n),
                    Err(_) => PreIdent::Str(ident.to_owned()),
                })
                .collect()
        });
        Some(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Pure-Rust SHA-256 (FIPS 180-4) returning lowercase hex.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64) * 8;
    let mut padded = data.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }

    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;

    #[test]
    fn semver_ordering() {
        let rc2 = SemVer::parse("1.5.0-rc.2").unwrap();
        let rc3 = SemVer::parse("v1.5.0-rc.3").unwrap();
        let stable = SemVer::parse("1.5.0").unwrap();
        let patch = SemVer::parse("v1.5.1").unwrap();

        assert!(rc2 < rc3);
        assert!(rc3 < stable);
        assert!(stable < patch);
        assert_eq!(SemVer::parse("v1.5.0"), Some(stable));
    }

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn extracts_binary_from_tar_gz() {
        let payload = b"ELF_FAKE_BINARY_DATA";
        let mut tar = vec![0u8; 512];
        let name = b"limusic-tui";
        tar[..name.len()].copy_from_slice(name);
        let size_oct = format!("{:011o}\0", payload.len());
        tar[124..136].copy_from_slice(size_oct.as_bytes());
        tar[156] = b'0';
        tar.extend_from_slice(payload);
        let rem = payload.len() % 512;
        if rem != 0 {
            tar.resize(tar.len() + (512 - rem), 0);
        }
        tar.resize(tar.len() + 1024, 0);

        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&tar).unwrap();
        let archive = gz.finish().unwrap();

        let extracted = extract_binary_from_tar_gz(&archive, "limusic-tui").unwrap();
        assert_eq!(extracted, payload);
    }
}
