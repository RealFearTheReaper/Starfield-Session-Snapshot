use crate::config::{AppConfig, ModManagerKind};
use crate::discovery::{DiscoveredEnvironment, VortexManifestRef};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VortexManifestSummary {
    pub filename: String,
    pub scope: String,
    pub deployment_method: String,
    pub file_count: usize,
    pub mod_count: usize,
    pub mtime_utc: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DataLayer {
    pub tag: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedModLayout {
    pub mod_manager: ModManagerKind,
    pub active_profile: Option<String>,
    /// Ordered lowest -> highest priority Data directories (Game Data, MO2 mods, Overwrite, My Games/Data).
    pub data_layers: Vec<DataLayer>,
    /// Effective Plugins.txt path (MO2 profile-local if present, otherwise standard AppData).
    pub plugins_txt: Option<PathBuf>,
    /// Effective StarfieldCustom.ini path.
    pub custom_ini: Option<PathBuf>,
    /// Effective StarfieldPrefs.ini path.
    pub prefs_ini: Option<PathBuf>,
    /// Extra directories to check for Papyrus/SFSE/crash logs (e.g., MO2 overwrite).
    pub extra_log_roots: Vec<PathBuf>,
    /// Enabled mod names (from MO2 modlist.txt or merged Vortex deployment manifests).
    pub managed_mod_names: Vec<String>,
    #[serde(default)]
    pub vortex_manifests: Vec<VortexManifestSummary>,
    #[serde(default)]
    pub vortex_deployment_methods: Vec<String>,
    #[serde(default)]
    pub vortex_total_deployed_files: usize,
    #[serde(skip)]
    pub vortex_data_file_mods: BTreeMap<String, String>,
    #[serde(skip)]
    pub vortex_game_root_file_mods: BTreeMap<String, String>,
    #[serde(default)]
    pub my_games_data_is_junction_to_game_data: bool,
}

fn strip_qt_byte_array(val: &str) -> String {
    let t = val.trim();
    if let Some(inner) = t.strip_prefix("@ByteArray(").and_then(|s| s.strip_suffix(')')) {
        return inner.to_string();
    }
    t.trim_matches('"').to_string()
}

fn parse_mo2_ini(ini_path: &Path) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let Ok(raw) = fs::read_to_string(ini_path) else {
        return map;
    };
    let mut section = String::new();
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with(';') || t.starts_with('#') {
            continue;
        }
        if t.starts_with('[') && t.ends_with(']') {
            section = t[1..t.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        if let Some(eq) = t.find('=') {
            let k = t[..eq].trim().to_ascii_lowercase();
            let v = strip_qt_byte_array(&t[eq + 1..]);
            map.insert(format!("{}.{}", section, k), v);
        }
    }
    map
}

pub(crate) fn canonical_paths_equal(a: &Path, b: &Path) -> bool {
    let Ok(a_c) = fs::canonicalize(a) else {
        return false;
    };
    let Ok(b_c) = fs::canonicalize(b) else {
        return false;
    };
    if cfg!(windows) {
        a_c.to_string_lossy()
            .eq_ignore_ascii_case(&b_c.to_string_lossy())
    } else {
        a_c == b_c
    }
}

fn normalize_vortex_rel_path(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_string();
    }
    s.trim_start_matches('/').to_ascii_lowercase()
}

pub(crate) fn find_exact_file_ci(dir: &Path, target_name: &str) -> Option<PathBuf> {
    let direct = dir.join(target_name);
    if direct.is_file() {
        return Some(direct);
    }
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file()
            && p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(target_name))
        {
            return Some(p);
        }
    }
    None
}

fn resolve_mo2_path(raw: Option<&String>, base_dir: &Path, default_sub: &str) -> PathBuf {
    match raw {
        Some(v) if !v.is_empty() => {
            let expanded = v.replace("%BASE_DIR%", &base_dir.to_string_lossy());
            let p = PathBuf::from(expanded);
            if p.is_absolute() {
                p
            } else {
                base_dir.join(p)
            }
        }
        _ => base_dir.join(default_sub),
    }
}

pub fn resolve_mod_layout(cfg: &AppConfig, env: &DiscoveredEnvironment) -> ResolvedModLayout {
    let mut data_layers = Vec::new();
    if let Some(ref gr) = env.game_root {
        let data = gr.join("Data");
        if data.exists() {
            data_layers.push(DataLayer {
                tag: "GameData".to_string(),
                path: data,
            });
        }
    }

    let mut plugins_txt = env.plugins_txt.clone();
    let mut custom_ini = env.docs_root.as_ref().map(|d| d.join("StarfieldCustom.ini"));
    let mut prefs_ini = env.docs_root.as_ref().map(|d| d.join("StarfieldPrefs.ini"));
    let mut extra_log_roots = Vec::new();
    let mut active_profile = None;
    let mut managed_mod_names = Vec::new();
    let mut vortex_manifests = Vec::new();
    let mut vortex_deployment_methods_set = BTreeSet::new();
    let mut vortex_total_deployed_files = 0usize;
    let mut vortex_data_file_mods = BTreeMap::new();
    let mut vortex_game_root_file_mods = BTreeMap::new();
    let mut my_games_data_is_junction_to_game_data = false;

    match env.detected_mod_manager {
        ModManagerKind::Mo2 => {
            if let Some(ref inst_dir) = env.mo2_instance_dir {
                let ini_map = parse_mo2_ini(&inst_dir.join("ModOrganizer.ini"));
                let base_dir = ini_map
                    .get("settings.base_directory")
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| inst_dir.clone());
                let mods_dir = resolve_mo2_path(ini_map.get("settings.mod_directory"), &base_dir, "mods");
                let overwrite_dir =
                    resolve_mo2_path(ini_map.get("settings.overwrite_directory"), &base_dir, "overwrite");
                let profiles_dir =
                    resolve_mo2_path(ini_map.get("settings.profiles_directory"), &base_dir, "profiles");

                let profile_name = cfg
                    .mod_manager
                    .mo2_profile
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| ini_map.get("general.selected_profile").cloned());

                if let Some(ref prof) = profile_name {
                    active_profile = Some(prof.clone());
                    let prof_dir = profiles_dir.join(prof);

                    // Profile-local plugins.txt & INIs override global ones when present
                    if let Some(prof_plugins) = find_exact_file_ci(&prof_dir, "plugins.txt") {
                        plugins_txt = Some(prof_plugins);
                    }
                    if let Some(prof_custom) = find_exact_file_ci(&prof_dir, "StarfieldCustom.ini") {
                        custom_ini = Some(prof_custom);
                    }
                    if let Some(prof_prefs) = find_exact_file_ci(&prof_dir, "StarfieldPrefs.ini") {
                        prefs_ini = Some(prof_prefs);
                    }

                    // modlist.txt lists highest priority first; reverse to layer lowest -> highest
                    let modlist_path = prof_dir.join("modlist.txt");
                    if let Ok(raw_list) = fs::read_to_string(&modlist_path) {
                        let mut enabled: Vec<String> = raw_list
                            .lines()
                            .filter_map(|l| l.trim().strip_prefix('+').map(|s| s.to_string()))
                            .collect();
                        enabled.reverse();
                        for mod_name in &enabled {
                            let mod_path = mods_dir.join(mod_name);
                            if mod_path.exists() {
                                data_layers.push(DataLayer {
                                    tag: format!("MO2:{}", mod_name),
                                    path: mod_path,
                                });
                            }
                        }
                        managed_mod_names = enabled;
                    }
                }

                if overwrite_dir.exists() {
                    data_layers.push(DataLayer {
                        tag: "MO2:Overwrite".to_string(),
                        path: overwrite_dir.clone(),
                    });
                    extra_log_roots.push(overwrite_dir);
                }
            }
        }
        ModManagerKind::Vortex => {
            let mut manifest_refs = env.vortex_manifests.clone();
            if manifest_refs.is_empty() {
                if let Some(ref dep_path) = env.vortex_deployment_json {
                    let scope = if env
                        .game_root
                        .as_deref()
                        .and_then(|gr| dep_path.parent().map(|p| canonical_paths_equal(gr, p)))
                        .unwrap_or(false)
                    {
                        "game_root"
                    } else if env
                        .game_root
                        .as_deref()
                        .and_then(|gr| {
                            dep_path
                                .parent()
                                .map(|p| canonical_paths_equal(&gr.join("Data"), p))
                        })
                        .unwrap_or(false)
                    {
                        "data"
                    } else {
                        "explicit"
                    };
                    manifest_refs.push(VortexManifestRef {
                        path: dep_path.clone(),
                        scope: scope.to_string(),
                    });
                }
            }

            let mut all_mods = BTreeSet::new();
            for m in &manifest_refs {
                let Ok(raw) = fs::read_to_string(&m.path) else {
                    continue;
                };
                let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
                    continue;
                };

                let deployment_method = val
                    .get("deploymentMethod")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
                if !deployment_method.is_empty() {
                    vortex_deployment_methods_set.insert(deployment_method.clone());
                }

                let is_game_root_target = match m.scope.as_str() {
                    "game_root" => true,
                    "data" => false,
                    _ => {
                        let target_path = val.get("targetPath").and_then(|t| t.as_str()).unwrap_or("");
                        if target_path.is_empty() {
                            false
                        } else {
                            let tp = Path::new(target_path);
                            let matches_game_root = env
                                .game_root
                                .as_deref()
                                .is_some_and(|gr| canonical_paths_equal(gr, tp));
                            let ends_with_data = target_path
                                .trim_end_matches(['\\', '/'])
                                .to_ascii_lowercase()
                                .ends_with("data");
                            matches_game_root && !ends_with_data
                        }
                    }
                };

                let mut manifest_mods = BTreeSet::new();
                let files_arr = val.get("files").and_then(|f| f.as_array());
                let file_count = files_arr.map_or(0, Vec::len);
                vortex_total_deployed_files += file_count;

                if let Some(files) = files_arr {
                    for f in files {
                        let Some(src) = f
                            .get("source")
                            .and_then(|s| s.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        else {
                            continue;
                        };
                        manifest_mods.insert(src.to_string());
                        all_mods.insert(src.to_string());

                        if let Some(rel_path) = f.get("relPath").and_then(|r| r.as_str()) {
                            let norm = normalize_vortex_rel_path(rel_path);
                            if !norm.is_empty() {
                                if is_game_root_target {
                                    vortex_game_root_file_mods.insert(norm.clone(), src.to_string());
                                    if let Some(stripped) = norm.strip_prefix("data/") {
                                        if !stripped.is_empty() {
                                            vortex_data_file_mods
                                                .insert(stripped.to_string(), src.to_string());
                                        }
                                    }
                                } else {
                                    vortex_data_file_mods.insert(norm, src.to_string());
                                }
                            }
                        }
                    }
                }

                let filename = m
                    .path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("vortex.deployment.json")
                    .to_string();
                let mtime_utc = fs::metadata(&m.path)
                    .ok()
                    .and_then(|meta| meta.modified().ok())
                    .map(|st| {
                        let dt: DateTime<Utc> = st.into();
                        dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
                    })
                    .unwrap_or_default();

                vortex_manifests.push(VortexManifestSummary {
                    filename,
                    scope: m.scope.clone(),
                    deployment_method,
                    file_count,
                    mod_count: manifest_mods.len(),
                    mtime_utc,
                });
            }
            managed_mod_names = all_mods.into_iter().collect();
        }
        ModManagerKind::Direct | ModManagerKind::Auto => {}
    }

    if let Some(ref docs) = env.docs_root {
        let docs_data = docs.join("Data");
        if docs_data.exists() {
            let game_data = env.game_root.as_ref().map(|g| g.join("Data"));
            if game_data
                .as_deref()
                .is_some_and(|gd| canonical_paths_equal(gd, &docs_data))
            {
                my_games_data_is_junction_to_game_data = true;
            } else {
                data_layers.push(DataLayer {
                    tag: "MyGamesData".to_string(),
                    path: docs_data,
                });
            }
        }
    }

    ResolvedModLayout {
        mod_manager: env.detected_mod_manager,
        active_profile,
        data_layers,
        plugins_txt,
        custom_ini,
        prefs_ini,
        extra_log_roots,
        managed_mod_names,
        vortex_manifests,
        vortex_deployment_methods: vortex_deployment_methods_set.into_iter().collect(),
        vortex_total_deployed_files,
        vortex_data_file_mods,
        vortex_game_root_file_mods,
        my_games_data_is_junction_to_game_data,
    }
}
