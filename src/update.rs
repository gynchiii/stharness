//! Self-update: check GitHub Releases for gynchiii/stharness and install the
//! prebuilt archive after verifying its SHA-256 checksum.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::http::{self, ClientRequest};
use crate::json;

pub const DEFAULT_REPO: &str = "gynchiii/stharness";
pub const API_BASE: &str = "https://api.github.com";
const CACHE_TTL: u64 = 24 * 3600;

#[derive(Debug, Clone, Default)]
pub struct Info {
    pub current: String,
    pub latest: String,
    pub available: bool,
    pub release_url: String,
    pub asset_url: String,
    pub checksums_url: String,
    pub asset_name: String,
}

#[derive(Debug, Clone)]
pub struct Client {
    pub api_base: String,
    pub repo: String,
    pub state_dir: String,
}

impl Client {
    pub fn new(state_dir: &str) -> Client {
        Client {
            api_base: API_BASE.into(),
            repo: DEFAULT_REPO.into(),
            state_dir: state_dir.to_string(),
        }
    }

    fn goos(&self) -> &'static str {
        match std::env::consts::OS {
            "macos" => "darwin",
            other => other,
        }
    }

    fn goarch(&self) -> &'static str {
        match std::env::consts::ARCH {
            "aarch64" => "arm64",
            "x86_64" => "amd64",
            other => other,
        }
    }

    pub fn asset_name(version: &str, goos: &str, goarch: &str) -> String {
        format!("stharness_{}_{}_{}.tar.gz", version, goos, goarch)
    }

    /// Compare dotted versions; returns negative, zero or positive.
    pub fn compare_versions(a: &str, b: &str) -> i32 {
        let pa = parse_semver(a);
        let pb = parse_semver(b);
        match (pa, pb) {
            (Some(x), Some(y)) => {
                for i in 0..3 {
                    if x[i] != y[i] {
                        return if x[i] < y[i] { -1 } else { 1 };
                    }
                }
                0
            }
            _ => a.cmp(b) as i32,
        }
    }

    fn cache_path(&self) -> String {
        format!("{}/update-check.json", self.state_dir)
    }

    /// Check for a newer release, using the 24 h cache when present.
    pub fn check_cached(&mut self, current: &str) -> Result<Info, String> {
        if let Some(info) = self.read_cache(current) {
            return Ok(info);
        }
        let info = self.check(current)?;
        self.write_cache(&info);
        Ok(info)
    }

    pub fn check(&self, current: &str) -> Result<Info, String> {
        let url = format!("{}/repos/{}/releases/latest", self.api_base, self.repo);
        let ua = format!("stharness/{}", normalize_version(current));
        let (status, body) = fetch_get_redirects(&url, &ua, Some("application/vnd.github+json"))
            .map_err(|e| format!("The release check failed: {}", e))?;
        if status != 200 {
            return Err(format!("The release check answered {}", status));
        }
        let v = json::parse(&String::from_utf8_lossy(&body))
            .map_err(|e| format!("The release check sent a reply that is not JSON: {}", e))?;
        let tag = v.str_or("tag_name", "");
        let latest = normalize_version(&tag);
        let mut info = Info {
            current: normalize_version(current),
            latest: latest.clone(),
            available: !latest.is_empty() && Self::compare_versions(&latest, current) > 0,
            release_url: v.str_or("html_url", ""),
            ..Default::default()
        };
        let want = Self::asset_name(&latest, self.goos(), self.goarch());
        for asset in v.get("assets").and_then(|a| a.as_arr()).unwrap_or(&[]) {
            let name = asset.str_or("name", "");
            let url = asset.str_or("browser_download_url", "");
            if name == want {
                info.asset_name = name;
                info.asset_url = url;
            } else if name == "checksums.txt" {
                info.checksums_url = url;
            }
        }
        Ok(info)
    }

    /// Download, verify and atomically replace the binary at target_path.
    pub fn apply(&self, current: &str, target_path: &str) -> Result<Info, String> {
        let info = self.check(current)?;
        if !info.available {
            return Ok(info);
        }
        if info.asset_url.is_empty() || info.checksums_url.is_empty() {
            return Err(format!(
                "The release has no asset for {}/{}",
                self.goos(),
                self.goarch()
            ));
        }
        let archive = self.download(&info.asset_url, 64 << 20)?;
        let sums = self.download(&info.checksums_url, 64 << 10)?;
        let want = parse_checksum(&String::from_utf8_lossy(&sums), &info.asset_name)
            .ok_or_else(|| "checksums.txt does not name the archive".to_string())?;
        let got = crate::sha256::hex(&crate::sha256::digest(&archive));
        if got != want {
            return Err("The archive checksum does not match checksums.txt".into());
        }
        let raw = crate::gzip::gunzip(&archive)?;
        let want_bin = if cfg!(windows) {
            "stharness.exe"
        } else {
            "stharness"
        };
        let bin = crate::tar::extract_by_name(&raw, want_bin)
            .ok_or_else(|| format!("The archive holds no {} binary", want_bin))?;
        replace_binary_atomic(target_path, &bin)?;
        Ok(info)
    }

    fn download(&self, url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        let ua = format!("stharness/{}", normalize_version(crate::VERSION));
        let (status, body) = fetch_get_redirects(url, &ua, None)?;
        if status != 200 {
            return Err(format!("Download answered {}", status));
        }
        if body.len() > max_bytes {
            return Err("The download is larger than expected".into());
        }
        Ok(body)
    }

    fn read_cache(&self, current: &str) -> Option<Info> {
        let raw = std::fs::read_to_string(self.cache_path()).ok()?;
        let v = json::parse(&raw).ok()?;
        let at = v.opt_int("checked_unix").unwrap_or(0) as u64;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        if now.saturating_sub(at) > CACHE_TTL {
            return None;
        }
        if v.str_or("current", "") != normalize_version(current) {
            return None;
        }
        let latest = v.str_or("latest", "");
        Some(Info {
            current: normalize_version(current),
            latest: latest.clone(),
            available: !latest.is_empty() && Self::compare_versions(&latest, current) > 0,
            release_url: v.str_or("release_url", ""),
            asset_name: v.str_or("asset_name", ""),
            asset_url: v.str_or("asset_url", ""),
            checksums_url: v.str_or("checksums_url", ""),
        })
    }

    fn write_cache(&self, info: &Info) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let v = json::obj(vec![
            ("checked_unix", json::Value::Int(now)),
            ("current", json::s(&info.current)),
            ("latest", json::s(&info.latest)),
            ("release_url", json::s(&info.release_url)),
            ("asset_name", json::s(&info.asset_name)),
            ("asset_url", json::s(&info.asset_url)),
            ("checksums_url", json::s(&info.checksums_url)),
        ]);
        let _ = crate::config::write_atomic_nosync(
            self.cache_path(),
            json::write_compact(&v).as_bytes(),
            0o600,
        );
    }
}

const MAX_REDIRECTS: usize = 5;

/// Issue a GET request and follow up to MAX_REDIRECTS HTTP redirects while
/// refusing https-to-http downgrades.
fn fetch_get_redirects(
    start_url: &str,
    user_agent: &str,
    accept: Option<&str>,
) -> Result<(u16, Vec<u8>), String> {
    let mut url = start_url.to_string();
    let started_https = url.starts_with("https://");
    for _ in 0..=MAX_REDIRECTS {
        let mut req = ClientRequest::new("GET", &url).header("User-Agent", user_agent);
        if let Some(a) = accept {
            req = req.header("Accept", a);
        }
        let (status, headers, body) = http::fetch(&req).map_err(|e| e.message)?;
        if !matches!(status, 301 | 302 | 303 | 307 | 308) {
            return Ok((status, body));
        }
        let Some(loc) = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("location"))
            .map(|(_, v)| v.trim())
            .filter(|v| !v.is_empty())
        else {
            return Err(format!(
                "Download answered {} without a Location header",
                status
            ));
        };
        let next = resolve_redirect(&url, loc)?;
        if started_https && !next.starts_with("https://") {
            return Err("Refused redirect from https to non-https URL".into());
        }
        url = next;
    }
    Err("Too many redirects while downloading update".into())
}

fn resolve_redirect(current: &str, location: &str) -> Result<String, String> {
    if location.starts_with("https://") || location.starts_with("http://") {
        return Ok(location.to_string());
    }
    if location.starts_with('/') {
        let scheme_end = current
            .find("://")
            .ok_or_else(|| format!("Invalid redirect base URL {}", current))?;
        let after = &current[scheme_end + 3..];
        let origin_end = after
            .find('/')
            .map(|i| scheme_end + 3 + i)
            .unwrap_or(current.len());
        return Ok(format!("{}{}", &current[..origin_end], location));
    }
    Err(format!("Unsupported redirect Location {}", location))
}

pub fn normalize_version(v: &str) -> String {
    v.trim().trim_start_matches('v').to_string()
}

fn parse_semver(s: &str) -> Option<[u32; 3]> {
    let s = normalize_version(s);
    let core = s.split('-').next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let mut out = [0u32; 3];
    for (i, p) in parts.iter().enumerate() {
        out[i] = p.parse().ok()?;
    }
    Some(out)
}

fn parse_checksum(sums: &str, asset: &str) -> Option<String> {
    for line in sums.lines() {
        let mut it = line.split_whitespace();
        let (Some(hash), Some(name)) = (it.next(), it.next()) else {
            continue;
        };
        let name = name.trim_start_matches('*');
        if name == asset {
            return Some(hash.to_lowercase());
        }
    }
    None
}

fn replace_binary_atomic(target: &str, data: &[u8]) -> Result<(), String> {
    let path = Path::new(target);
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    crate::config::write_atomic(&real, data, 0o755)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o755));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(Client::compare_versions("0.7.0", "0.6.0") > 0);
        assert_eq!(Client::compare_versions("v0.6.0", "0.6.0"), 0);
        assert!(Client::compare_versions("0.5.1", "0.6.0") < 0);
        assert_eq!(normalize_version("v1.2.3"), "1.2.3");
    }

    #[test]
    fn asset_name_and_checksum() {
        assert_eq!(
            Client::asset_name("0.6.0", "darwin", "arm64"),
            "stharness_0.6.0_darwin_arm64.tar.gz"
        );
        let sums = "aa11  stharness_0.6.0_darwin_arm64.tar.gz\nbb22  other.tar.gz\n";
        assert_eq!(
            parse_checksum(sums, "stharness_0.6.0_darwin_arm64.tar.gz").unwrap(),
            "aa11"
        );
        assert!(parse_checksum(sums, "missing.tar.gz").is_none());
    }

    #[test]
    fn download_follows_http_redirects() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 1024];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.starts_with("GET /start ") {
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://{}/final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        addr
                    );
                    let _ = stream.write_all(resp.as_bytes());
                } else {
                    let resp =
                        "HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\npayload";
                    let _ = stream.write_all(resp.as_bytes());
                }
            }
        });
        let client = Client::new("/tmp");
        let got = client
            .download(&format!("http://{}/start", addr), 1024)
            .unwrap();
        assert_eq!(got, b"payload");
        handle.join().unwrap();
    }
}
