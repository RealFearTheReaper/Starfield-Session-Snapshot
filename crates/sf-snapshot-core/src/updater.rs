use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration as StdDuration;

pub const GITHUB_REPO_OWNER: &str = "RealFearTheReaper";
pub const GITHUB_REPO_NAME: &str = "Starfield-Session-Snapshot";
pub const GITHUB_RELEASES_API_URL: &str =
    "https://api.github.com/repos/RealFearTheReaper/Starfield-Session-Snapshot/releases/latest";
pub const GITHUB_RELEASES_LATEST_WEB_URL: &str =
    "https://github.com/RealFearTheReaper/Starfield-Session-Snapshot/releases/latest";

pub const AUTO_CHECK_INTERVAL_HOURS: i64 = 24;
pub const MANUAL_CHECK_DEBOUNCE_SECS: u64 = 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseInfo {
    /// Normalized SemVer string without leading 'v' (e.g. "0.2.4").
    pub version: String,
    /// Original GitHub tag name (e.g. "v0.2.4").
    pub tag_name: String,
    /// Release display title.
    pub name: String,
    /// Public GitHub Release HTML URL.
    pub html_url: String,
    /// Direct download URL for the matching OS/arch archive if found.
    pub download_url: Option<String>,
    /// Matched release asset filename (e.g. "Starfield-Session-Snapshot-windows-x64.zip").
    pub asset_name: Option<String>,
    /// ISO-8601 published timestamp from GitHub, if available.
    pub published_at: Option<String>,
    /// Release notes body (Markdown).
    pub body: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateCacheState {
    pub etag: Option<String>,
    pub last_checked_utc: Option<DateTime<Utc>>,
    pub latest_release: Option<ReleaseInfo>,
}

impl UpdateCacheState {
    pub fn cache_path_for_config(config_path: &Path) -> PathBuf {
        config_path
            .parent()
            .map(|p| p.join("update_state.json"))
            .unwrap_or_else(|| PathBuf::from("update_state.json"))
    }

    pub fn load(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), std::io::Error> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let serialized = serde_json::to_string_pretty(self)
            .map_err(std::io::Error::other)?;
        fs::write(path, serialized)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    UpToDate {
        current_version: String,
        latest_version: Option<String>,
        checked_utc: Option<DateTime<Utc>>,
        from_cache: bool,
    },
    UpdateAvailable {
        current_version: String,
        release: ReleaseInfo,
        checked_utc: Option<DateTime<Utc>>,
        from_cache: bool,
    },
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().trim_start_matches(['v', 'V']);
        if trimmed.is_empty() {
            return None;
        }
        // Strip optional +build metadata
        let without_build = trimmed.split('+').next().unwrap_or(trimmed);
        let (core, pre) = match without_build.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
            _ => (without_build, None),
        };
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts
            .next()
            .map(|p| p.parse::<u64>().ok())
            .unwrap_or(Some(0))?;
        if parts.next().is_some() {
            return None;
        }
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
                (None, Some(_)) => Ordering::Greater, // stable > prerelease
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

pub fn normalize_version_tag(raw: &str) -> String {
    raw.trim().trim_start_matches(['v', 'V']).to_string()
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (SemVer::parse(current), SemVer::parse(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

pub fn should_auto_check(cache: &UpdateCacheState, now: DateTime<Utc>) -> bool {
    match cache.last_checked_utc {
        None => true,
        Some(last) => now.signed_duration_since(last) >= Duration::hours(AUTO_CHECK_INTERVAL_HOURS),
    }
}

pub fn expected_asset_name_for_platform(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("windows", "x86_64") => Some("Starfield-Session-Snapshot-windows-x64.zip"),
        ("linux", "x86_64") => Some("Starfield-Session-Snapshot-linux-x64.tar.gz"),
        ("macos", "aarch64") => Some("Starfield-Session-Snapshot-macos-arm64.tar.gz"),
        _ => None,
    }
}

pub fn current_platform_asset_name() -> Option<&'static str> {
    expected_asset_name_for_platform(std::env::consts::OS, std::env::consts::ARCH)
}

pub fn platform_download_label() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "Download for Windows (.zip)",
        ("linux", "x86_64") => "Download for Linux (.tar.gz)",
        ("macos", "aarch64") => "Download for macOS (.tar.gz)",
        _ => "Open Release Page",
    }
}

#[derive(Debug, Deserialize)]
struct GithubReleaseApiResponse {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GithubReleaseAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubReleaseAsset {
    name: String,
    browser_download_url: String,
}

pub fn parse_github_release_json(
    raw_json: &str,
    target_os: &str,
    target_arch: &str,
) -> Result<ReleaseInfo, String> {
    let parsed: GithubReleaseApiResponse =
        serde_json::from_str(raw_json).map_err(|e| format!("Invalid GitHub release JSON: {}", e))?;
    let tag_name = parsed.tag_name.trim().to_string();
    let version = normalize_version_tag(&tag_name);
    if SemVer::parse(&version).is_none() {
        return Err(format!("Unrecognized release version tag '{}'", tag_name));
    }

    let wanted_asset = expected_asset_name_for_platform(target_os, target_arch);
    let matched = wanted_asset.and_then(|expected| {
        parsed
            .assets
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(expected))
    });

    let html_url = parsed
        .html_url
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| {
            format!(
                "https://github.com/{}/{}/releases/tag/{}",
                GITHUB_REPO_OWNER, GITHUB_REPO_NAME, tag_name
            )
        });

    let name = parsed
        .name
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| format!("v{}", version));

    Ok(ReleaseInfo {
        version,
        tag_name,
        name,
        html_url,
        download_url: matched.map(|a| a.browser_download_url.clone()),
        asset_name: matched.map(|a| a.name.clone()),
        published_at: parsed.published_at,
        body: parsed.body.unwrap_or_default().trim().to_string(),
    })
}

pub fn parse_tag_from_redirect_location(location: &str) -> Option<String> {
    let clean = location.split(['?', '#']).next()?.trim_end_matches('/');
    let (_, tag) = clean.rsplit_once("/releases/tag/")?;
    let tag = tag.trim();
    if tag.is_empty() || SemVer::parse(tag).is_none() {
        return None;
    }
    Some(tag.to_string())
}

fn evaluate_release(
    current_version: &str,
    release: Option<ReleaseInfo>,
    checked_utc: Option<DateTime<Utc>>,
    from_cache: bool,
) -> UpdateCheckOutcome {
    let cur_norm = normalize_version_tag(current_version);
    match release {
        Some(rel) if is_newer_version(&cur_norm, &rel.version) => {
            UpdateCheckOutcome::UpdateAvailable {
                current_version: cur_norm,
                release: rel,
                checked_utc,
                from_cache,
            }
        }
        Some(rel) => UpdateCheckOutcome::UpToDate {
            current_version: cur_norm,
            latest_version: Some(rel.version),
            checked_utc,
            from_cache,
        },
        None => UpdateCheckOutcome::UpToDate {
            current_version: cur_norm,
            latest_version: None,
            checked_utc,
            from_cache,
        },
    }
}

/// Reads `update_state.json` beside `config_path` with zero network I/O
/// and returns the last persisted `UpdateCheckOutcome`, or `None` if no
/// verified check has been persisted yet.
pub fn cached_update_outcome(
    current_version: &str,
    config_path: &Path,
) -> Option<UpdateCheckOutcome> {
    let cache_path = UpdateCacheState::cache_path_for_config(config_path);
    let cache = UpdateCacheState::load(&cache_path);
    if cache.last_checked_utc.is_none() && cache.latest_release.is_none() {
        return None;
    }
    Some(evaluate_release(
        current_version,
        cache.latest_release,
        cache.last_checked_utc,
        true,
    ))
}

fn fallback_redirect_check(
    agent: &ureq::Agent,
    user_agent: &str,
    target_os: &str,
    target_arch: &str,
) -> Result<ReleaseInfo, String> {
    let resp = agent
        .head(GITHUB_RELEASES_LATEST_WEB_URL)
        .header("User-Agent", user_agent)
        .config()
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .call()
        .map_err(|e| format!("Network error during fallback check: {}", e))?;

    let status = resp.status().as_u16();
    if !(300..400).contains(&status) {
        return Err(format!("GitHub API rate-limited and fallback returned HTTP {}", status));
    }

    let loc = resp
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| "GitHub redirect missing Location header".to_string())?;

    let tag_name = parse_tag_from_redirect_location(loc)
        .ok_or_else(|| format!("Could not parse release tag from redirect '{}'", loc))?;
    let version = normalize_version_tag(&tag_name);
    let html_url = format!(
        "https://github.com/{}/{}/releases/tag/{}",
        GITHUB_REPO_OWNER, GITHUB_REPO_NAME, tag_name
    );
    let asset_name = expected_asset_name_for_platform(target_os, target_arch).map(String::from);
    let download_url = asset_name.as_ref().map(|a| {
        format!(
            "https://github.com/{}/{}/releases/download/{}/{}",
            GITHUB_REPO_OWNER, GITHUB_REPO_NAME, tag_name, a
        )
    });

    Ok(ReleaseInfo {
        version: version.clone(),
        tag_name,
        name: format!("v{}", version),
        html_url,
        download_url,
        asset_name,
        published_at: None,
        body: "Release notes preview was skipped because GitHub's anonymous API rate limit was reached for your IP. Click View on GitHub to read the full changelog.".to_string(),
    })
}

/// Checks GitHub Releases for a newer version of Starfield Session Snapshot.
///
/// - When `force_network` is `false`, respects the 24-hour throttle stored in `update_state.json`
///   and returns the cached result with zero network traffic.
/// - Sends `If-None-Match` with the saved ETag so unchanged checks return HTTP 304 (which does
///   not count against GitHub's 60 req/hr unauthenticated rate limit).
/// - Falls back to a `HEAD /releases/latest` redirect check on HTTP 403/429 rate-limit responses.
pub fn check_for_updates(
    current_version: &str,
    config_path: &Path,
    force_network: bool,
) -> UpdateCheckOutcome {
    let cache_path = UpdateCacheState::cache_path_for_config(config_path);
    let mut cache = UpdateCacheState::load(&cache_path);
    let now = Utc::now();

    if !force_network && !should_auto_check(&cache, now) {
        return evaluate_release(
            current_version,
            cache.latest_release,
            cache.last_checked_utc,
            true,
        );
    }

    let user_agent = format!("sf-snapshot/{}", normalize_version_tag(current_version));
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(StdDuration::from_secs(5)))
        .timeout_global(Some(StdDuration::from_secs(12)))
        .http_status_as_error(false)
        .build()
        .into();

    let mut req = agent
        .get(GITHUB_RELEASES_API_URL)
        .header("User-Agent", &user_agent)
        .header("Accept", "application/vnd.github+json");
    if let Some(ref etag) = cache.etag {
        req = req.header("If-None-Match", etag);
    }

    let resp = match req.call() {
        Ok(r) => r,
        Err(e) => {
            return UpdateCheckOutcome::Failed(format!("Could not reach GitHub: {}", e));
        }
    };

    let status = resp.status().as_u16();
    match status {
        200 => {
            let new_etag = resp
                .headers()
                .get("etag")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            let body = match resp.into_body().read_to_string() {
                Ok(b) => b,
                Err(e) => {
                    return UpdateCheckOutcome::Failed(format!(
                        "Failed to read GitHub release response: {}",
                        e
                    ));
                }
            };
            match parse_github_release_json(&body, std::env::consts::OS, std::env::consts::ARCH) {
                Ok(release) => {
                    cache.etag = new_etag;
                    cache.last_checked_utc = Some(now);
                    cache.latest_release = Some(release.clone());
                    let _ = cache.save(&cache_path);
                    evaluate_release(current_version, Some(release), Some(now), false)
                }
                Err(e) => UpdateCheckOutcome::Failed(e),
            }
        }
        304 => {
            cache.last_checked_utc = Some(now);
            let _ = cache.save(&cache_path);
            evaluate_release(current_version, cache.latest_release, Some(now), false)
        }
        403 | 429 => {
            match fallback_redirect_check(
                &agent,
                &user_agent,
                std::env::consts::OS,
                std::env::consts::ARCH,
            ) {
                Ok(release) => {
                    cache.last_checked_utc = Some(now);
                    cache.latest_release = Some(release.clone());
                    let _ = cache.save(&cache_path);
                    evaluate_release(current_version, Some(release), Some(now), false)
                }
                Err(e) => UpdateCheckOutcome::Failed(e),
            }
        }
        404 => UpdateCheckOutcome::Failed("No published GitHub releases found yet.".to_string()),
        code => UpdateCheckOutcome::Failed(format!("GitHub returned HTTP {}", code)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_semver_comparison_handles_v_prefix_numeric_order_and_prerelease() {
        assert!(is_newer_version("0.2.3", "0.2.4"));
        assert!(is_newer_version("0.2.3", "v0.10.0"));
        assert!(is_newer_version("0.2.3", "1.0.0"));
        assert!(!is_newer_version("0.2.3", "v0.2.3"));
        assert!(!is_newer_version("0.2.3", "0.2.2"));
        assert!(is_newer_version("0.3.0-rc.1", "0.3.0"));
        assert!(!is_newer_version("0.3.0", "0.3.0-rc.1"));
        assert!(!is_newer_version("0.2.3", "not-a-version"));
    }

    #[test]
    fn test_parse_github_release_json_matches_os_asset() {
        let sample = r###"{
            "tag_name": "v0.3.0",
            "name": "v0.3.0 — Update Checker",
            "html_url": "https://github.com/RealFearTheReaper/Starfield-Session-Snapshot/releases/tag/v0.3.0",
            "published_at": "2026-12-18T12:00:00Z",
            "body": "## What's Changed\n- Added quiet update check",
            "assets": [
                {
                    "name": "Starfield-Session-Snapshot-windows-x64.zip",
                    "browser_download_url": "https://github.com/RealFearTheReaper/Starfield-Session-Snapshot/releases/download/v0.3.0/Starfield-Session-Snapshot-windows-x64.zip"
                },
                {
                    "name": "Starfield-Session-Snapshot-linux-x64.tar.gz",
                    "browser_download_url": "https://github.com/RealFearTheReaper/Starfield-Session-Snapshot/releases/download/v0.3.0/Starfield-Session-Snapshot-linux-x64.tar.gz"
                },
                {
                    "name": "Starfield-Session-Snapshot-macos-arm64.tar.gz",
                    "browser_download_url": "https://github.com/RealFearTheReaper/Starfield-Session-Snapshot/releases/download/v0.3.0/Starfield-Session-Snapshot-macos-arm64.tar.gz"
                }
            ]
        }"###;

        let win = parse_github_release_json(sample, "windows", "x86_64").unwrap();
        assert_eq!(win.version, "0.3.0");
        assert_eq!(
            win.asset_name.as_deref(),
            Some("Starfield-Session-Snapshot-windows-x64.zip")
        );
        assert!(win
            .download_url
            .as_deref()
            .unwrap()
            .ends_with("windows-x64.zip"));

        let lin = parse_github_release_json(sample, "linux", "x86_64").unwrap();
        assert_eq!(
            lin.asset_name.as_deref(),
            Some("Starfield-Session-Snapshot-linux-x64.tar.gz")
        );

        let mac = parse_github_release_json(sample, "macos", "aarch64").unwrap();
        assert_eq!(
            mac.asset_name.as_deref(),
            Some("Starfield-Session-Snapshot-macos-arm64.tar.gz")
        );

        let other = parse_github_release_json(sample, "freebsd", "x86_64").unwrap();
        assert!(other.download_url.is_none());
        assert!(other.html_url.ends_with("/releases/tag/v0.3.0"));
    }

    #[test]
    fn test_parse_tag_from_redirect_location() {
        assert_eq!(
            parse_tag_from_redirect_location(
                "https://github.com/RealFearTheReaper/Starfield-Session-Snapshot/releases/tag/v0.2.5"
            ),
            Some("v0.2.5".to_string())
        );
        assert_eq!(
            parse_tag_from_redirect_location(
                "https://github.com/RealFearTheReaper/Starfield-Session-Snapshot/releases/tag/v0.2.5?foo=1"
            ),
            Some("v0.2.5".to_string())
        );
        assert_eq!(
            parse_tag_from_redirect_location(
                "https://github.com/RealFearTheReaper/Starfield-Session-Snapshot/releases"
            ),
            None
        );
    }

    #[test]
    fn test_auto_check_throttle_and_cache_roundtrip() {
        let tmp = tempdir().unwrap();
        let cfg_path = tmp.path().join("config.toml");
        let cache_path = UpdateCacheState::cache_path_for_config(&cfg_path);

        let now = Utc::now();
        let empty = UpdateCacheState::default();
        assert!(should_auto_check(&empty, now));

        let recent = UpdateCacheState {
            etag: Some("W/\"abc123\"".to_string()),
            last_checked_utc: Some(now - Duration::hours(6)),
            latest_release: Some(ReleaseInfo {
                version: "0.2.4".to_string(),
                tag_name: "v0.2.4".to_string(),
                name: "v0.2.4".to_string(),
                html_url: "https://github.com/RealFearTheReaper/Starfield-Session-Snapshot/releases/tag/v0.2.4".to_string(),
                download_url: None,
                asset_name: None,
                published_at: None,
                body: "Bug fixes".to_string(),
            }),
        };
        recent.save(&cache_path).unwrap();
        let loaded = UpdateCacheState::load(&cache_path);
        assert_eq!(loaded.etag.as_deref(), Some("W/\"abc123\""));
        assert!(!should_auto_check(&loaded, now));

        // Zero-network cache hydration returns None when file is absent
        let missing_cfg = tmp.path().join("missing_dir").join("config.toml");
        assert!(cached_update_outcome("0.2.3", &missing_cfg).is_none());

        // Non-forced check and cached_update_outcome preserve exact original last_checked_utc
        let expected_checked = now - Duration::hours(6);
        let outcome = check_for_updates("0.2.3", &cfg_path, false);
        match outcome {
            UpdateCheckOutcome::UpdateAvailable {
                release,
                checked_utc,
                from_cache,
                ..
            } => {
                assert!(from_cache);
                assert_eq!(release.version, "0.2.4");
                assert_eq!(checked_utc, Some(expected_checked));
            }
            other => panic!("expected cached UpdateAvailable, got {:?}", other),
        }

        let hydrated_up_to_date = cached_update_outcome("0.2.4", &cfg_path)
            .expect("saved update_state.json should hydrate without network");
        match hydrated_up_to_date {
            UpdateCheckOutcome::UpToDate {
                current_version,
                latest_version,
                checked_utc,
                from_cache,
            } => {
                assert_eq!(current_version, "0.2.4");
                assert_eq!(latest_version.as_deref(), Some("0.2.4"));
                assert_eq!(checked_utc, Some(expected_checked));
                assert!(from_cache);
            }
            other => panic!("expected hydrated UpToDate, got {:?}", other),
        }

        // Expired after 24 hours
        let stale = UpdateCacheState {
            last_checked_utc: Some(now - Duration::hours(25)),
            ..loaded
        };
        assert!(should_auto_check(&stale, now));
    }
}
