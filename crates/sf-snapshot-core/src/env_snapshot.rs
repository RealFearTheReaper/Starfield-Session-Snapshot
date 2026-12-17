use crate::config::{ModManagerKind, PrivacyConfig};
use crate::ini::{
    merge_ini_case_insensitive, parse_compact_ini_or_toml_settings, parse_filtered_ini,
    parse_ini_or_toml_kv,
};
use crate::mod_organizer::{find_exact_file_ci, ResolvedModLayout, VortexManifestSummary};
use crate::pe_version::read_pe_version;
use crate::redact::redact_text;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

const SFSE_CUSTOM_OVERRIDE_MAX_BYTES: u64 = 64 * 1024;
const SFSE_CUSTOM_OVERRIDE_MAX_FILES: usize = 32;
const SFSE_PLUGIN_SCAN_MAX_DEPTH: usize = 4;
const SFSE_PLUGIN_SETTINGS_MAX_BYTES: u64 = 64 * 1024;
const SFSE_PLUGIN_SETTINGS_MAX_ENTRIES: usize = 64;
const SFSE_PLUGIN_SETTINGS_MAX_VALUE_CHARS: usize = 160;

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub source: String,
    pub bytes: u64,
    pub mtime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vortex_mod: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SfseDllEntry {
    pub name: String,
    pub source: String,
    pub file_version: String,
    pub product_version: String,
    pub bytes: u64,
    pub mtime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vortex_mod: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LooseFileEntry {
    pub source: String,
    pub path: String,
    pub bytes: u64,
    pub mtime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vortex_mod: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ba2ArchiveEntry {
    pub filename: String,
    pub size_bytes: u64,
    pub mtime_utc: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vortex_mod: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameRootBinaryEntry {
    pub filename: String,
    pub size_bytes: u64,
    pub mtime_utc: String,
    pub file_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vortex_mod: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddressLibraryEntry {
    pub filename: String,
    pub size_bytes: u64,
    pub mtime_utc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vortex_mod: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirSummaryCount {
    pub file_count: usize,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnvironmentSnapshot {
    pub schema_version: u32,
    pub mod_manager: ModManagerKind,
    pub active_profile: Option<String>,
    pub starfield_exe_version: String,
    #[serde(default)]
    pub managed_mod_names: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vortex_manifests: Vec<VortexManifestSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vortex_deployment_methods: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub vortex_total_deployed_files: usize,
    #[serde(default)]
    pub my_games_data_is_junction_to_game_data: bool,
    #[serde(default)]
    pub plugins_txt_entries: Vec<String>,
    #[serde(default)]
    pub starfield_ccc_entries: Vec<String>,
    #[serde(default)]
    pub data_plugin_files: Vec<FileEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ba2_archives: Vec<Ba2ArchiveEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub game_root_dlls: Vec<GameRootBinaryEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub address_library_files: Vec<AddressLibraryEntry>,
    #[serde(default)]
    pub sfse_dll_plugins: Vec<SfseDllEntry>,
    #[serde(default)]
    pub sfse_plugin_configs: Vec<FileEntry>,
    #[serde(default)]
    pub loose_tracked_files: Vec<LooseFileEntry>,
    #[serde(default)]
    pub loose_summary_only_counts: BTreeMap<String, DirSummaryCount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ini_starfield_base: Option<BTreeMap<String, BTreeMap<String, String>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ini_sfse: Option<BTreeMap<String, BTreeMap<String, String>>>,
    #[serde(default)]
    pub ini_custom_relevant: Option<BTreeMap<String, BTreeMap<String, String>>>,
    #[serde(default)]
    pub ini_prefs_relevant: Option<BTreeMap<String, BTreeMap<String, String>>>,
    #[serde(default)]
    pub ini_engine_fixes: Option<BTreeMap<String, BTreeMap<String, String>>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ini_engine_fixes_sources: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ini_engine_fixes_overrides: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sfse_custom_overrides: BTreeMap<String, BTreeMap<String, BTreeMap<String, String>>>,
}

#[derive(Debug, Clone)]
pub struct BuiltEnvironment {
    pub fingerprint: String,
    pub snapshot: EnvironmentSnapshot,
    pub pretty_json: String,
    pub redacted_ini: bool,
    pub engine_fixes_ini_path: Option<PathBuf>,
    pub engine_fixes_custom_ini_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnvironmentDiff {
    #[serde(default)]
    pub plugins_txt_added: Vec<String>,
    #[serde(default)]
    pub plugins_txt_removed: Vec<String>,
    #[serde(default)]
    pub managed_mods_changed: Vec<String>,
    #[serde(default)]
    pub sfse_dlls_changed: Vec<String>,
    #[serde(default)]
    pub sfse_configs_changed: Vec<String>,
    #[serde(default)]
    pub data_plugins_changed: Vec<String>,
    #[serde(default)]
    pub loose_files_changed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ba2_archives_changed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub game_root_dlls_changed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub address_library_changed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sfse_config_settings_changed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vortex_manifests_changed: Vec<String>,
}

fn fmt_mtime_utc(meta: &fs::Metadata) -> String {
    meta.modified()
        .ok()
        .map(|st| {
            let dt: DateTime<Utc> = st.into();
            dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
        })
        .unwrap_or_default()
}

fn sha256_hex_12(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    let digest = hex::encode(hasher.finalize());
    digest.chars().take(12).collect()
}

fn has_consecutive_digits(s: &str, min_run: usize) -> bool {
    let mut run = 0usize;
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            run += 1;
            if run >= min_run {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

pub(crate) fn is_backup_or_archive_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if [".bak", ".old", ".orig", ".baked", ".tmp"]
        .iter()
        .any(|suf| lower.ends_with(suf))
    {
        return true;
    }
    if lower.contains("_202") {
        return true;
    }
    let stem = Path::new(&lower)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&lower);
    has_consecutive_digits(stem, 8)
}

pub(crate) fn is_generic_sfse_custom_override_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower == "starfieldenginefixescustom.ini" || is_backup_or_archive_filename(name) {
        return false;
    }
    [
        "custom.ini",
        "_custom.ini",
        ".custom.ini",
        "user.ini",
        "_user.ini",
        "custom.toml",
        "_custom.toml",
        ".custom.toml",
    ]
    .iter()
    .any(|suf| lower.ends_with(suf))
}

fn canonical_or_self(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn canonical_key(path: &Path) -> String {
    let canon = canonical_or_self(path);
    let s = canon.to_string_lossy();
    if cfg!(windows) {
        s.to_ascii_lowercase()
    } else {
        s.into_owned()
    }
}

fn redact_opt_str(val: Option<&String>, privacy: &PrivacyConfig) -> Option<String> {
    val.map(|s| redact_text(s, privacy).text)
}

fn lookup_data_vortex_mod(
    layout: &ResolvedModLayout,
    layer_tag: &str,
    rel_lower: &str,
    privacy: &PrivacyConfig,
) -> Option<String> {
    if layout.mod_manager == ModManagerKind::Vortex && layer_tag == "GameData" {
        redact_opt_str(layout.vortex_data_file_mods.get(rel_lower), privacy)
    } else {
        None
    }
}

fn is_tracked_game_root_binary(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "sfse_loader.exe"
            | "winhttp.dll"
            | "bink2w64.dll"
            | "dinput8.dll"
            | "dxgi.dll"
            | "libxess.dll"
    ) || ((lower.starts_with("sfse_1_")
        || lower.starts_with("nvngx_dlss")
        || lower.starts_with("sl.")
        || lower.starts_with("ckpe"))
        && lower.ends_with(".dll"))
}

fn read_noncomment_lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .map(|raw| {
            raw.lines()
                .map(|l| l.trim())
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .map(|l| l.to_string())
                .collect()
        })
        .unwrap_or_default()
}

pub fn build_environment_snapshot(
    game_root: Option<&Path>,
    layout: &ResolvedModLayout,
    privacy: &PrivacyConfig,
) -> BuiltEnvironment {
    let plugins_txt_entries = layout
        .plugins_txt
        .as_deref()
        .filter(|p| p.exists())
        .map(read_noncomment_lines)
        .unwrap_or_default();

    let starfield_ccc_entries = game_root
        .map(|g| g.join("Starfield.ccc"))
        .filter(|p| p.exists())
        .map(|p| read_noncomment_lines(&p))
        .unwrap_or_default();

    let starfield_exe_version = game_root
        .map(|g| g.join("Starfield.exe"))
        .filter(|p| p.exists())
        .and_then(|p| read_pe_version(&p))
        .map(|v| v.file_version)
        .unwrap_or_default();

    // Virtual-merged maps keyed by lowercase filename/relative path so higher-priority layers (MO2 mods/Overwrite) win
    let mut data_plugins_map: BTreeMap<String, FileEntry> = BTreeMap::new();
    let mut ba2_archives_map: BTreeMap<String, Ba2ArchiveEntry> = BTreeMap::new();
    let mut address_library_map: BTreeMap<String, AddressLibraryEntry> = BTreeMap::new();
    let mut sfse_dlls_map: BTreeMap<String, SfseDllEntry> = BTreeMap::new();
    let mut sfse_configs_map: BTreeMap<String, FileEntry> = BTreeMap::new();
    let mut sfse_config_paths: BTreeMap<String, (String, String, PathBuf)> = BTreeMap::new();
    let mut loose_files_map: BTreeMap<String, LooseFileEntry> = BTreeMap::new();
    let mut loose_summary: BTreeMap<String, DirSummaryCount> = BTreeMap::new();
    let mut engine_fixes_ini_path: Option<PathBuf> = None;
    let mut engine_fixes_custom_ini_path: Option<PathBuf> = None;
    let mut sfse_ini_path: Option<PathBuf> = None;
    let mut sfse_custom_override_paths: BTreeMap<String, (String, PathBuf)> = BTreeMap::new();
    let mut my_games_data_is_junction_to_game_data = layout.my_games_data_is_junction_to_game_data;
    let mut seen_layer_canons: BTreeSet<String> = BTreeSet::new();

    let tracked_dirs = [
        "Scripts",
        "Interface",
        "Meshes",
        "Animations",
        "Strings",
        "Geometries",
        "Materials",
        "Vis",
        "Seq",
        "LODSettings",
    ];
    let summary_dirs = ["Textures", "Sound", "Music", "Video"];

    for layer in &layout.data_layers {
        if !layer.path.exists() {
            continue;
        }
        if !seen_layer_canons.insert(canonical_key(&layer.path)) {
            if layer.tag == "MyGamesData" {
                my_games_data_is_junction_to_game_data = true;
            }
            continue;
        }

        // Top-level .esm/.esp/.esl plugins and .ba2 archives
        if let Ok(entries) = fs::read_dir(&layer.path) {
            for entry in entries.flatten() {
                let p = entry.path();
                if !p.is_file() {
                    continue;
                }
                let ext = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())
                    .unwrap_or_default();
                if matches!(ext.as_str(), "esm" | "esp" | "esl") {
                    if let (Some(name), Ok(meta)) =
                        (p.file_name().and_then(|n| n.to_str()), entry.metadata())
                    {
                        let key = name.to_ascii_lowercase();
                        let vortex_mod =
                            lookup_data_vortex_mod(layout, &layer.tag, &key, privacy);
                        data_plugins_map.insert(
                            key,
                            FileEntry {
                                name: name.to_string(),
                                source: layer.tag.clone(),
                                bytes: meta.len(),
                                mtime: fmt_mtime_utc(&meta),
                                vortex_mod,
                                settings: None,
                            },
                        );
                    }
                } else if ext == "ba2" {
                    if let (Some(name), Ok(meta)) =
                        (p.file_name().and_then(|n| n.to_str()), entry.metadata())
                    {
                        let key = name.to_ascii_lowercase();
                        let vortex_mod =
                            lookup_data_vortex_mod(layout, &layer.tag, &key, privacy);
                        ba2_archives_map.insert(
                            key,
                            Ba2ArchiveEntry {
                                filename: name.to_string(),
                                size_bytes: meta.len(),
                                mtime_utc: fmt_mtime_utc(&meta),
                                source: layer.tag.clone(),
                                vortex_mod,
                            },
                        );
                    }
                }
            }
        }

        // SFSE/sfse.ini
        let sfse_dir = layer.path.join("SFSE");
        if sfse_dir.is_dir() {
            if let Some(p) = find_exact_file_ci(&sfse_dir, "sfse.ini") {
                sfse_ini_path = Some(p);
            }
        }

        // Recursive SFSE/Plugins DLLs, Address Library bins, configs, and StarfieldEngineFixes.ini
        let sfse_plugins = sfse_dir.join("Plugins");
        if sfse_plugins.exists() {
            for entry in WalkDir::new(&sfse_plugins)
                .max_depth(SFSE_PLUGIN_SCAN_MAX_DEPTH)
                .sort_by_file_name()
                .into_iter()
                .flatten()
            {
                if !entry.file_type().is_file() {
                    continue;
                }
                let p = entry.path();
                let Ok(rel_sub) = p.strip_prefix(&sfse_plugins) else {
                    continue;
                };
                let Some(file_name) = p.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let Ok(meta) = entry.metadata() else {
                    continue;
                };

                let rel_str = rel_sub.to_string_lossy().replace('\\', "/");
                let rel_lower = rel_str.to_ascii_lowercase();
                let file_name_lower = file_name.to_ascii_lowercase();
                let vortex_key = format!("sfse/plugins/{}", rel_lower);
                let vortex_mod =
                    lookup_data_vortex_mod(layout, &layer.tag, &vortex_key, privacy);

                if entry.depth() == 1
                    && file_name_lower.starts_with("versionlib-")
                    && file_name_lower.ends_with(".bin")
                {
                    address_library_map.insert(
                        file_name_lower,
                        AddressLibraryEntry {
                            filename: file_name.to_string(),
                            size_bytes: meta.len(),
                            mtime_utc: fmt_mtime_utc(&meta),
                            source: Some(layer.tag.clone()),
                            vortex_mod,
                        },
                    );
                    continue;
                }

                let ext = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())
                    .unwrap_or_default();

                if ext == "dll" {
                    let vi = read_pe_version(p).unwrap_or_default();
                    sfse_dlls_map.insert(
                        rel_lower,
                        SfseDllEntry {
                            name: rel_str,
                            source: layer.tag.clone(),
                            file_version: vi.file_version,
                            product_version: vi.product_version,
                            bytes: meta.len(),
                            mtime: fmt_mtime_utc(&meta),
                            vortex_mod,
                        },
                    );
                } else if matches!(ext.as_str(), "ini" | "toml" | "json") {
                    sfse_configs_map.insert(
                        rel_lower.clone(),
                        FileEntry {
                            name: rel_str.clone(),
                            source: layer.tag.clone(),
                            bytes: meta.len(),
                            mtime: fmt_mtime_utc(&meta),
                            vortex_mod,
                            settings: None,
                        },
                    );
                    sfse_config_paths.insert(
                        rel_lower.clone(),
                        (ext, file_name.to_string(), p.to_path_buf()),
                    );

                    if entry.depth() == 1
                        && file_name.eq_ignore_ascii_case("StarfieldEngineFixes.ini")
                    {
                        engine_fixes_ini_path = Some(p.to_path_buf());
                    } else if entry.depth() == 1
                        && file_name.eq_ignore_ascii_case("StarfieldEngineFixesCustom.ini")
                    {
                        engine_fixes_custom_ini_path = Some(p.to_path_buf());
                    } else if is_generic_sfse_custom_override_filename(file_name) {
                        sfse_custom_override_paths
                            .insert(rel_lower, (rel_str, p.to_path_buf()));
                    }
                }
            }
        }

        // Tracked loose files
        for sub in &tracked_dirs {
            let sub_dir = layer.path.join(sub);
            if !sub_dir.exists() {
                continue;
            }
            for entry in WalkDir::new(&sub_dir).into_iter().flatten() {
                if !entry.file_type().is_file() {
                    continue;
                }
                if let (Ok(rel), Ok(meta)) =
                    (entry.path().strip_prefix(&layer.path), entry.metadata())
                {
                    let rel_str = rel.to_string_lossy().replace('\\', "/");
                    let rel_lower = rel_str.to_ascii_lowercase();
                    let vortex_mod =
                        lookup_data_vortex_mod(layout, &layer.tag, &rel_lower, privacy);
                    loose_files_map.insert(
                        rel_lower,
                        LooseFileEntry {
                            source: layer.tag.clone(),
                            path: rel_str,
                            bytes: meta.len(),
                            mtime: fmt_mtime_utc(&meta),
                            vortex_mod,
                        },
                    );
                }
            }
        }

        // Summary-only asset counts
        for sub in &summary_dirs {
            let sub_dir = layer.path.join(sub);
            if !sub_dir.exists() {
                continue;
            }
            let mut count = 0usize;
            let mut total_bytes = 0u64;
            for entry in WalkDir::new(&sub_dir).into_iter().flatten() {
                if entry.file_type().is_file() {
                    count += 1;
                    if let Ok(meta) = entry.metadata() {
                        total_bytes += meta.len();
                    }
                }
            }
            if count > 0 {
                let entry = loose_summary
                    .entry((*sub).to_string())
                    .or_insert(DirSummaryCount {
                        file_count: 0,
                        total_bytes: 0,
                    });
                entry.file_count += count;
                entry.total_bytes += total_bytes;
            }
        }
    }

    // Parse compact key-setting summaries for winning SFSE plugin .ini/.toml configs (non-EngineFixes, <= 64 KB)
    let mut sfse_plugin_settings_redacted = false;
    for (rel_lower, (ext, file_name, path)) in sfse_config_paths {
        if !matches!(ext.as_str(), "ini" | "toml")
            || rel_lower == "starfieldenginefixes.ini"
            || rel_lower == "starfieldenginefixescustom.ini"
            || is_backup_or_archive_filename(&file_name)
        {
            continue;
        }
        if let Some((settings, was_redacted)) = parse_compact_ini_or_toml_settings(
            &path,
            SFSE_PLUGIN_SETTINGS_MAX_BYTES,
            SFSE_PLUGIN_SETTINGS_MAX_ENTRIES,
            SFSE_PLUGIN_SETTINGS_MAX_VALUE_CHARS,
            privacy,
        ) {
            sfse_plugin_settings_redacted |= was_redacted;
            if let Some(cfg_entry) = sfse_configs_map.get_mut(&rel_lower) {
                cfg_entry.settings = Some(settings);
            }
        }
    }

    // Scan <GameRoot> for loader/proxy/upscaler/CKPE binaries
    let mut game_root_dlls_map: BTreeMap<String, GameRootBinaryEntry> = BTreeMap::new();
    if let Some(gr) = game_root {
        if let Ok(entries) = fs::read_dir(gr) {
            for entry in entries.flatten() {
                let p = entry.path();
                if !p.is_file() {
                    continue;
                }
                let Some(fname) = p.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if !is_tracked_game_root_binary(fname) {
                    continue;
                }
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                let lower = fname.to_ascii_lowercase();
                let file_version = read_pe_version(&p)
                    .map(|v| v.file_version)
                    .unwrap_or_default();
                let vortex_mod = if layout.mod_manager == ModManagerKind::Vortex {
                    redact_opt_str(layout.vortex_game_root_file_mods.get(&lower), privacy)
                } else {
                    None
                };
                game_root_dlls_map.insert(
                    lower,
                    GameRootBinaryEntry {
                        filename: fname.to_string(),
                        size_bytes: meta.len(),
                        mtime_utc: fmt_mtime_utc(&meta),
                        file_version,
                        vortex_mod,
                    },
                );
            }
        }
    }

    let starfield_base_ini = game_root
        .and_then(|g| find_exact_file_ci(g, "Starfield.ini"))
        .and_then(|p| parse_filtered_ini(&p, &[], privacy));
    let sfse_ini = sfse_ini_path
        .as_deref()
        .and_then(|p| parse_filtered_ini(p, &[], privacy));

    let custom_ini = layout
        .custom_ini
        .as_deref()
        .and_then(|p| parse_filtered_ini(p, &["Archive", "Papyrus", "General", "SaveGame"], privacy));
    let prefs_ini = layout
        .prefs_ini
        .as_deref()
        .and_then(|p| parse_filtered_ini(p, &["SaveGame", "General", "Papyrus"], privacy));

    let sef_base_parsed = engine_fixes_ini_path
        .as_deref()
        .and_then(|p| parse_filtered_ini(p, &[], privacy));
    let sef_custom_parsed = engine_fixes_custom_ini_path
        .as_deref()
        .and_then(|p| parse_filtered_ini(p, &[], privacy));

    let mut ini_engine_fixes_sources = Vec::new();
    if sef_base_parsed.is_some() {
        let name = engine_fixes_ini_path
            .as_deref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("StarfieldEngineFixes.ini");
        ini_engine_fixes_sources.push(name.to_string());
    }
    if sef_custom_parsed.is_some() {
        let name = engine_fixes_custom_ini_path
            .as_deref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("StarfieldEngineFixesCustom.ini");
        ini_engine_fixes_sources.push(name.to_string());
    }

    let sef_merged = merge_ini_case_insensitive(sef_base_parsed, sef_custom_parsed);
    let ini_engine_fixes = if ini_engine_fixes_sources.is_empty() {
        None
    } else {
        Some(sef_merged.sections)
    };
    let ini_engine_fixes_overrides = sef_merged.overrides;

    let mut sfse_custom_overrides: BTreeMap<String, BTreeMap<String, BTreeMap<String, String>>> =
        BTreeMap::new();
    let mut sfse_custom_redacted = false;
    let mut seen_override_canonical: BTreeSet<PathBuf> = BTreeSet::new();
    for (_lower_name, (orig_name, path)) in sfse_custom_override_paths {
        if sfse_custom_overrides.len() >= SFSE_CUSTOM_OVERRIDE_MAX_FILES {
            break;
        }
        if !seen_override_canonical.insert(canonical_or_self(&path)) {
            continue;
        }
        if let Some(parsed) =
            parse_ini_or_toml_kv(&path, SFSE_CUSTOM_OVERRIDE_MAX_BYTES, "root", privacy)
        {
            sfse_custom_redacted |= parsed.redacted;
            if !parsed.sections.is_empty() {
                sfse_custom_overrides.insert(orig_name, parsed.sections);
            }
        }
    }

    let redacted_ini = starfield_base_ini.as_ref().is_some_and(|i| i.redacted)
        || sfse_ini.as_ref().is_some_and(|i| i.redacted)
        || custom_ini.as_ref().is_some_and(|i| i.redacted)
        || prefs_ini.as_ref().is_some_and(|i| i.redacted)
        || sef_merged.redacted
        || sfse_custom_redacted
        || sfse_plugin_settings_redacted;

    let managed_mod_names: Vec<String> = layout
        .managed_mod_names
        .iter()
        .map(|m| redact_text(m, privacy).text)
        .collect();

    let snapshot = EnvironmentSnapshot {
        schema_version: 2,
        mod_manager: layout.mod_manager,
        active_profile: layout.active_profile.clone(),
        starfield_exe_version,
        managed_mod_names,
        vortex_manifests: layout.vortex_manifests.clone(),
        vortex_deployment_methods: layout.vortex_deployment_methods.clone(),
        vortex_total_deployed_files: layout.vortex_total_deployed_files,
        my_games_data_is_junction_to_game_data,
        plugins_txt_entries,
        starfield_ccc_entries,
        data_plugin_files: data_plugins_map.into_values().collect(),
        ba2_archives: ba2_archives_map.into_values().collect(),
        game_root_dlls: game_root_dlls_map.into_values().collect(),
        address_library_files: address_library_map.into_values().collect(),
        sfse_dll_plugins: sfse_dlls_map.into_values().collect(),
        sfse_plugin_configs: sfse_configs_map.into_values().collect(),
        loose_tracked_files: loose_files_map.into_values().collect(),
        loose_summary_only_counts: loose_summary,
        ini_starfield_base: starfield_base_ini.map(|i| i.sections),
        ini_sfse: sfse_ini.map(|i| i.sections),
        ini_custom_relevant: custom_ini.map(|i| i.sections),
        ini_prefs_relevant: prefs_ini.map(|i| i.sections),
        ini_engine_fixes,
        ini_engine_fixes_sources,
        ini_engine_fixes_overrides,
        sfse_custom_overrides,
    };

    let compact = serde_json::to_string(&snapshot).unwrap_or_default();
    let pretty_json = serde_json::to_string_pretty(&snapshot).unwrap_or_default();
    let fingerprint = sha256_hex_12(&compact);

    BuiltEnvironment {
        fingerprint,
        snapshot,
        pretty_json,
        redacted_ini,
        engine_fixes_ini_path,
        engine_fixes_custom_ini_path,
    }
}

fn compare_sig_maps(
    old_map: &BTreeMap<String, String>,
    new_map: &BTreeMap<String, String>,
) -> Vec<String> {
    let mut changes = Vec::new();
    for (k, v) in new_map {
        match old_map.get(k) {
            None => changes.push(format!("ADDED: {}", k)),
            Some(old_v) if old_v != v => changes.push(format!("MODIFIED: {}", k)),
            _ => {}
        }
    }
    for k in old_map.keys() {
        if !new_map.contains_key(k) {
            changes.push(format!("REMOVED: {}", k));
        }
    }
    changes.sort();
    changes
}

pub fn compare_env_snapshots(
    prev: &EnvironmentSnapshot,
    curr: &EnvironmentSnapshot,
) -> EnvironmentDiff {
    let plugins_txt_added: Vec<String> = curr
        .plugins_txt_entries
        .iter()
        .filter(|e| !prev.plugins_txt_entries.contains(e))
        .cloned()
        .collect();
    let plugins_txt_removed: Vec<String> = prev
        .plugins_txt_entries
        .iter()
        .filter(|e| !curr.plugins_txt_entries.contains(e))
        .cloned()
        .collect();

    let mut managed_mods_changed = Vec::new();
    for m in &curr.managed_mod_names {
        if !prev.managed_mod_names.contains(m) {
            managed_mods_changed.push(format!("ADDED: {}", m));
        }
    }
    for m in &prev.managed_mod_names {
        if !curr.managed_mod_names.contains(m) {
            managed_mods_changed.push(format!("REMOVED: {}", m));
        }
    }
    managed_mods_changed.sort();

    let map_dlls = |list: &[SfseDllEntry]| -> BTreeMap<String, String> {
        list.iter()
            .map(|d| {
                (
                    d.name.clone(),
                    format!("{}|{}|{}", d.bytes, d.mtime, d.file_version),
                )
            })
            .collect()
    };
    let map_files = |list: &[FileEntry]| -> BTreeMap<String, String> {
        list.iter()
            .map(|f| (f.name.clone(), format!("{}|{}", f.bytes, f.mtime)))
            .collect()
    };
    let map_sfse_configs = |list: &[FileEntry]| -> BTreeMap<String, String> {
        list.iter()
            .map(|f| {
                let settings_sig = serde_json::to_string(&f.settings).unwrap_or_default();
                (
                    f.name.clone(),
                    format!("{}|{}|{}", f.bytes, f.mtime, settings_sig),
                )
            })
            .collect()
    };
    let map_loose = |list: &[LooseFileEntry]| -> BTreeMap<String, String> {
        list.iter()
            .map(|f| (f.path.clone(), format!("{}|{}|{}", f.source, f.bytes, f.mtime)))
            .collect()
    };
    let map_game_root_dlls = |list: &[GameRootBinaryEntry]| -> BTreeMap<String, String> {
        list.iter()
            .map(|d| {
                (
                    d.filename.clone(),
                    format!("{}|{}|{}", d.size_bytes, d.mtime_utc, d.file_version),
                )
            })
            .collect()
    };
    let map_addr_lib = |list: &[AddressLibraryEntry]| -> BTreeMap<String, String> {
        list.iter()
            .map(|a| (a.filename.clone(), format!("{}|{}", a.size_bytes, a.mtime_utc)))
            .collect()
    };
    let map_vortex_manifests = |list: &[VortexManifestSummary]| -> BTreeMap<String, String> {
        list.iter()
            .map(|m| {
                (
                    format!("{}/{}", m.scope, m.filename),
                    format!("{}|{}|{}", m.deployment_method, m.file_count, m.mod_count),
                )
            })
            .collect()
    };

    let prev_ba2: BTreeMap<&str, &Ba2ArchiveEntry> = prev
        .ba2_archives
        .iter()
        .map(|b| (b.filename.as_str(), b))
        .collect();
    let curr_ba2: BTreeMap<&str, &Ba2ArchiveEntry> = curr
        .ba2_archives
        .iter()
        .map(|b| (b.filename.as_str(), b))
        .collect();
    let mut ba2_archives_changed = Vec::new();
    for (name, curr_entry) in &curr_ba2 {
        match prev_ba2.get(name) {
            None => ba2_archives_changed.push(format!("ADDED: {}", name)),
            Some(prev_entry) if prev_entry.size_bytes != curr_entry.size_bytes => {
                ba2_archives_changed.push(format!(
                    "MODIFIED: {} (resized {} -> {} bytes)",
                    name, prev_entry.size_bytes, curr_entry.size_bytes
                ));
            }
            Some(prev_entry) if prev_entry.mtime_utc != curr_entry.mtime_utc => {
                ba2_archives_changed.push(format!("MODIFIED: {}", name));
            }
            _ => {}
        }
    }
    for name in prev_ba2.keys() {
        if !curr_ba2.contains_key(name) {
            ba2_archives_changed.push(format!("REMOVED: {}", name));
        }
    }
    ba2_archives_changed.sort();

    let prev_cfg_map: BTreeMap<&str, &FileEntry> = prev
        .sfse_plugin_configs
        .iter()
        .map(|c| (c.name.as_str(), c))
        .collect();
    let curr_cfg_map: BTreeMap<&str, &FileEntry> = curr
        .sfse_plugin_configs
        .iter()
        .map(|c| (c.name.as_str(), c))
        .collect();
    let mut sfse_config_settings_changed = Vec::new();
    for (name, curr_cfg) in &curr_cfg_map {
        let Some(prev_cfg) = prev_cfg_map.get(name) else {
            continue;
        };
        let empty = BTreeMap::new();
        let old_s = prev_cfg.settings.as_ref().unwrap_or(&empty);
        let new_s = curr_cfg.settings.as_ref().unwrap_or(&empty);
        for (k, new_v) in new_s {
            match old_s.get(k) {
                None => {
                    sfse_config_settings_changed.push(format!("ADDED: {} [{}] = {}", name, k, new_v));
                }
                Some(old_v) if old_v != new_v => {
                    sfse_config_settings_changed.push(format!(
                        "MODIFIED: {} [{}]: {} -> {}",
                        name, k, old_v, new_v
                    ));
                }
                _ => {}
            }
        }
        for (k, old_v) in old_s {
            if !new_s.contains_key(k) {
                sfse_config_settings_changed.push(format!("REMOVED: {} [{}] = {}", name, k, old_v));
            }
        }
    }
    sfse_config_settings_changed.sort();

    EnvironmentDiff {
        plugins_txt_added,
        plugins_txt_removed,
        managed_mods_changed,
        sfse_dlls_changed: compare_sig_maps(&map_dlls(&prev.sfse_dll_plugins), &map_dlls(&curr.sfse_dll_plugins)),
        sfse_configs_changed: compare_sig_maps(
            &map_sfse_configs(&prev.sfse_plugin_configs),
            &map_sfse_configs(&curr.sfse_plugin_configs),
        ),
        data_plugins_changed: compare_sig_maps(
            &map_files(&prev.data_plugin_files),
            &map_files(&curr.data_plugin_files),
        ),
        loose_files_changed: compare_sig_maps(
            &map_loose(&prev.loose_tracked_files),
            &map_loose(&curr.loose_tracked_files),
        ),
        ba2_archives_changed,
        game_root_dlls_changed: compare_sig_maps(
            &map_game_root_dlls(&prev.game_root_dlls),
            &map_game_root_dlls(&curr.game_root_dlls),
        ),
        address_library_changed: compare_sig_maps(
            &map_addr_lib(&prev.address_library_files),
            &map_addr_lib(&curr.address_library_files),
        ),
        sfse_config_settings_changed,
        vortex_manifests_changed: compare_sig_maps(
            &map_vortex_manifests(&prev.vortex_manifests),
            &map_vortex_manifests(&curr.vortex_manifests),
        ),
    }
}
