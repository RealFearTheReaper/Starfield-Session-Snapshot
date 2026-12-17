use crate::config::{AppConfig, ModManagerKind};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

pub const STARFIELD_STEAM_APP_ID: &str = "1716740";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VortexManifestRef {
    pub path: PathBuf,
    pub scope: String, // "game_root", "data", or "explicit"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredEnvironment {
    pub os_name: String,
    pub platform_tag: String,
    pub game_root: Option<PathBuf>,
    pub docs_root: Option<PathBuf>,
    pub plugins_txt: Option<PathBuf>,
    pub wine_prefix: Option<PathBuf>,
    pub detected_mod_manager: ModManagerKind,
    pub mo2_instance_dir: Option<PathBuf>,
    pub vortex_deployment_json: Option<PathBuf>,
    #[serde(default)]
    pub vortex_manifests: Vec<VortexManifestRef>,
    pub media_dirs: Vec<PathBuf>,
}

fn is_vortex_deployment_manifest_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("vortex.deployment") && lower.ends_with(".json")
}

fn canonical_path_key(path: &Path) -> String {
    let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = canon.to_string_lossy();
    if cfg!(windows) {
        s.to_ascii_lowercase()
    } else {
        s.into_owned()
    }
}

pub fn discover_vortex_manifests(
    game_root: &Path,
    explicit_path: Option<&Path>,
) -> Vec<VortexManifestRef> {
    let mut manifests = Vec::new();
    let mut seen_canon = BTreeSet::new();

    let scan_dir = |dir: &Path,
                    scope: &str,
                    manifests: &mut Vec<VortexManifestRef>,
                    seen_canon: &mut BTreeSet<String>| {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if !p.is_file() {
                    continue;
                }
                let Some(fname) = p.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if is_vortex_deployment_manifest_name(fname)
                    && seen_canon.insert(canonical_path_key(&p))
                {
                    manifests.push(VortexManifestRef {
                        path: p,
                        scope: scope.to_string(),
                    });
                }
            }
        }
    };

    // Scan game_root and game_root/Data before explicit_path so standard paths keep their scope
    scan_dir(game_root, "game_root", &mut manifests, &mut seen_canon);
    let data_dir = game_root.join("Data");
    if data_dir.is_dir() {
        scan_dir(&data_dir, "data", &mut manifests, &mut seen_canon);
    }

    if let Some(ep) = explicit_path {
        if ep.is_file() && seen_canon.insert(canonical_path_key(ep)) {
            let game_root_key = canonical_path_key(game_root);
            let data_dir_key = canonical_path_key(&data_dir);
            let scope = match ep.parent().map(canonical_path_key) {
                Some(ref pk) if *pk == game_root_key => "game_root",
                Some(ref pk) if data_dir.exists() && *pk == data_dir_key => "data",
                _ => "explicit",
            };
            manifests.push(VortexManifestRef {
                path: ep.to_path_buf(),
                scope: scope.to_string(),
            });
        }
    }

    manifests.sort_by(|a, b| {
        let rank = |s: &str| match s {
            "game_root" => 0u8,
            "data" => 1u8,
            _ => 2u8,
        };
        let fname_a = a
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let fname_b = b
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        rank(&a.scope)
            .cmp(&rank(&b.scope))
            .then_with(|| fname_a.cmp(&fname_b))
            .then_with(|| {
                a.path
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .cmp(&b.path.to_string_lossy().to_ascii_lowercase())
            })
    });

    manifests
}

fn parse_vdf_library_paths(vdf_path: &Path) -> Vec<PathBuf> {
    let Ok(raw) = fs::read_to_string(vdf_path) else {
        return Vec::new();
    };
    let rx = Regex::new(r#"(?i)"path"\s+"([^"]+)""#).unwrap();
    let mut out = Vec::new();
    for cap in rx.captures_iter(&raw) {
        let p = cap[1].replace("\\\\", "\\");
        let pb = PathBuf::from(p);
        if pb.exists() {
            out.push(pb);
        }
    }
    out
}

fn steam_root_candidates() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if cfg!(windows) {
        roots.push(PathBuf::from(r"C:\Program Files (x86)\Steam"));
        roots.push(PathBuf::from(r"C:\Program Files\Steam"));
        for drive in ['C', 'D', 'E', 'F', 'G'] {
            roots.push(PathBuf::from(format!(r"{}:\Steam", drive)));
            roots.push(PathBuf::from(format!(r"{}:\SteamLibrary", drive)));
        }
    } else if cfg!(target_os = "linux") {
        if let Some(home) = dirs::home_dir() {
            roots.push(home.join(".local/share/Steam"));
            roots.push(home.join(".steam/steam"));
            roots.push(home.join(".steam/root"));
            roots.push(home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"));
        }
    } else if cfg!(target_os = "macos") {
        if let Some(home) = dirs::home_dir() {
            roots.push(home.join("Library/Application Support/Steam"));
        }
    }
    roots.into_iter().filter(|p| p.exists()).collect()
}

fn discover_steam_libraries() -> Vec<PathBuf> {
    let mut libs = Vec::new();
    for root in steam_root_candidates() {
        if !libs.contains(&root) {
            libs.push(root.clone());
        }
        let vdf = root.join("steamapps").join("libraryfolders.vdf");
        if vdf.exists() {
            for lib in parse_vdf_library_paths(&vdf) {
                if !libs.contains(&lib) {
                    libs.push(lib);
                }
            }
        }
    }
    libs
}

fn discover_game_root(steam_libs: &[PathBuf]) -> Option<PathBuf> {
    for lib in steam_libs {
        let cand = lib.join("steamapps").join("common").join("Starfield");
        if cand.join("Starfield.exe").exists() || cand.join("Data").exists() {
            return Some(cand);
        }
    }
    if cfg!(windows) {
        for drive in ['C', 'D', 'E', 'F'] {
            let xbox = PathBuf::from(format!(r"{}:\XboxGames\Starfield\Content", drive));
            if xbox.exists() {
                return Some(xbox);
            }
        }
    }
    None
}

fn discover_proton_prefix(steam_libs: &[PathBuf], explicit_prefix: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit_prefix {
        if p.exists() {
            return Some(p.to_path_buf());
        }
    }
    if cfg!(windows) {
        return None;
    }
    for lib in steam_libs {
        let pfx = lib
            .join("steamapps")
            .join("compatdata")
            .join(STARFIELD_STEAM_APP_ID)
            .join("pfx");
        if pfx.exists() {
            return Some(pfx);
        }
    }
    None
}

fn discover_media_dirs(steam_roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut push_if_exists = |p: PathBuf| {
        if p.exists() && !found.contains(&p) {
            found.push(p);
        }
    };

    // Steam screenshots for Starfield (AppID 1716740)
    for root in steam_roots {
        let userdata = root.join("userdata");
        if let Ok(entries) = fs::read_dir(&userdata) {
            for entry in entries.flatten() {
                let shots = entry
                    .path()
                    .join("760")
                    .join("remote")
                    .join(STARFIELD_STEAM_APP_ID)
                    .join("screenshots");
                push_if_exists(shots);
            }
        }
    }

    // OS-standard capture folders (Xbox Game Bar, ShadowPlay, AMD ReLive)
    if let Some(videos) = dirs::video_dir() {
        push_if_exists(videos.join("Captures"));
        push_if_exists(videos.join("Starfield"));
        push_if_exists(videos.join("Radeon ReLive").join("Starfield"));
    }
    if let Some(pics) = dirs::picture_dir() {
        push_if_exists(pics.join("Screenshots"));
    }
    if let Some(docs) = dirs::document_dir() {
        push_if_exists(docs.join("ShareX").join("Screenshots"));
    }

    found
}

pub fn discover_environment(cfg: &AppConfig) -> DiscoveredEnvironment {
    let steam_roots = steam_root_candidates();
    let steam_libs = discover_steam_libraries();

    let game_root = cfg
        .paths
        .game_root
        .clone()
        .filter(|p| p.exists())
        .or_else(|| discover_game_root(&steam_libs));

    let wine_prefix = discover_proton_prefix(&steam_libs, cfg.paths.wine_prefix.as_deref());

    let (docs_root, plugins_txt) = if cfg!(windows) {
        let docs = cfg
            .paths
            .docs_root
            .clone()
            .filter(|p| p.exists())
            .or_else(|| dirs::document_dir().map(|d| d.join("My Games").join("Starfield")));
        let plugins = cfg
            .paths
            .plugins_txt
            .clone()
            .filter(|p| p.exists())
            .or_else(|| dirs::data_local_dir().map(|d| d.join("Starfield").join("Plugins.txt")));
        (docs, plugins)
    } else if let Some(ref pfx) = wine_prefix {
        let user_root = pfx.join("drive_c").join("users").join("steamuser");
        let docs = cfg
            .paths
            .docs_root
            .clone()
            .filter(|p| p.exists())
            .or_else(|| Some(user_root.join("Documents").join("My Games").join("Starfield")));
        let plugins = cfg
            .paths
            .plugins_txt
            .clone()
            .filter(|p| p.exists())
            .or_else(|| {
                Some(
                    user_root
                        .join("AppData")
                        .join("Local")
                        .join("Starfield")
                        .join("Plugins.txt"),
                )
            });
        (docs, plugins)
    } else {
        (cfg.paths.docs_root.clone(), cfg.paths.plugins_txt.clone())
    };

    // Detect MO2 instance
    let mo2_instance_dir = cfg
        .mod_manager
        .mo2_instance_dir
        .clone()
        .filter(|p| p.exists())
        .or_else(|| {
            dirs::data_local_dir()
                .map(|d| d.join("ModOrganizer").join("Starfield"))
                .filter(|p| p.join("ModOrganizer.ini").exists())
        });

    // Detect Vortex deployment manifests (game_root + Data/vortex.deployment*.json + explicit override)
    let explicit_vortex = cfg
        .mod_manager
        .vortex_deployment_json
        .as_deref()
        .filter(|p| p.is_file());
    let vortex_manifests = if let Some(ref gr) = game_root {
        discover_vortex_manifests(gr, explicit_vortex)
    } else if let Some(ep) = explicit_vortex {
        vec![VortexManifestRef {
            path: ep.to_path_buf(),
            scope: "explicit".to_string(),
        }]
    } else {
        Vec::new()
    };

    let vortex_deployment_json = explicit_vortex
        .map(|p| p.to_path_buf())
        .or_else(|| {
            vortex_manifests
                .iter()
                .find(|m| m.scope == "data")
                .or_else(|| vortex_manifests.first())
                .map(|m| m.path.clone())
        });

    let detected_mod_manager = match cfg.mod_manager.kind {
        ModManagerKind::Auto => {
            if mo2_instance_dir.is_some() {
                ModManagerKind::Mo2
            } else if !vortex_manifests.is_empty() || vortex_deployment_json.is_some() {
                ModManagerKind::Vortex
            } else {
                ModManagerKind::Direct
            }
        }
        explicit => explicit,
    };

    let media_dirs = if cfg.media.auto_detect_dirs {
        discover_media_dirs(&steam_roots)
    } else {
        Vec::new()
    };

    let platform_tag = if cfg!(windows) {
        "windows-native".to_string()
    } else if cfg!(target_os = "linux") {
        if wine_prefix.is_some() {
            "linux-proton".to_string()
        } else {
            "linux".to_string()
        }
    } else if cfg!(target_os = "macos") {
        "macos-wine".to_string()
    } else {
        std::env::consts::OS.to_string()
    };

    DiscoveredEnvironment {
        os_name: format!("{} ({})", std::env::consts::OS, std::env::consts::ARCH),
        platform_tag,
        game_root,
        docs_root,
        plugins_txt,
        wine_prefix,
        detected_mod_manager,
        mo2_instance_dir,
        vortex_deployment_json,
        vortex_manifests,
        media_dirs,
    }
}
