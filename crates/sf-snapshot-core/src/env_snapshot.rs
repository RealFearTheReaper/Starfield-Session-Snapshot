use crate::config::{ModManagerKind, PrivacyConfig};
use crate::ini::{merge_ini_case_insensitive, parse_filtered_ini, parse_ini_or_toml_kv};
use crate::mod_organizer::ResolvedModLayout;
use crate::pe_version::read_pe_version;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

const SFSE_CUSTOM_OVERRIDE_MAX_BYTES: u64 = 64 * 1024;
const SFSE_CUSTOM_OVERRIDE_MAX_FILES: usize = 32;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub source: String,
    pub bytes: u64,
    pub mtime: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SfseDllEntry {
    pub name: String,
    pub source: String,
    pub file_version: String,
    pub product_version: String,
    pub bytes: u64,
    pub mtime: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LooseFileEntry {
    pub source: String,
    pub path: String,
    pub bytes: u64,
    pub mtime: String,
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
    pub managed_mod_names: Vec<String>,
    pub plugins_txt_entries: Vec<String>,
    pub starfield_ccc_entries: Vec<String>,
    pub data_plugin_files: Vec<FileEntry>,
    pub sfse_dll_plugins: Vec<SfseDllEntry>,
    pub sfse_plugin_configs: Vec<FileEntry>,
    pub loose_tracked_files: Vec<LooseFileEntry>,
    pub loose_summary_only_counts: BTreeMap<String, DirSummaryCount>,
    pub ini_custom_relevant: Option<BTreeMap<String, BTreeMap<String, String>>>,
    pub ini_prefs_relevant: Option<BTreeMap<String, BTreeMap<String, String>>>,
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
    pub plugins_txt_added: Vec<String>,
    pub plugins_txt_removed: Vec<String>,
    pub managed_mods_changed: Vec<String>,
    pub sfse_dlls_changed: Vec<String>,
    pub sfse_configs_changed: Vec<String>,
    pub data_plugins_changed: Vec<String>,
    pub loose_files_changed: Vec<String>,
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
    let mut sfse_dlls_map: BTreeMap<String, SfseDllEntry> = BTreeMap::new();
    let mut sfse_configs_map: BTreeMap<String, FileEntry> = BTreeMap::new();
    let mut loose_files_map: BTreeMap<String, LooseFileEntry> = BTreeMap::new();
    let mut loose_summary: BTreeMap<String, DirSummaryCount> = BTreeMap::new();
    let mut engine_fixes_ini_path: Option<PathBuf> = None;
    let mut engine_fixes_custom_ini_path: Option<PathBuf> = None;
    let mut sfse_custom_override_paths: BTreeMap<String, (String, PathBuf)> = BTreeMap::new();

    let tracked_dirs = ["Scripts", "Interface", "Meshes", "Animations", "Strings"];
    let summary_dirs = ["Textures", "Sound", "Music", "Video"];

    for layer in &layout.data_layers {
        if !layer.path.exists() {
            continue;
        }

        // Top-level .esm/.esp/.esl plugins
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
                    if let (Some(name), Ok(meta)) = (p.file_name().and_then(|n| n.to_str()), entry.metadata()) {
                        data_plugins_map.insert(
                            name.to_ascii_lowercase(),
                            FileEntry {
                                name: name.to_string(),
                                source: layer.tag.clone(),
                                bytes: meta.len(),
                                mtime: fmt_mtime_utc(&meta),
                            },
                        );
                    }
                }
            }
        }

        // SFSE/Plugins DLLs + configs + StarfieldEngineFixes.ini
        let sfse_plugins = layer.path.join("SFSE").join("Plugins");
        if sfse_plugins.exists() {
            if let Ok(entries) = fs::read_dir(&sfse_plugins) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if !p.is_file() {
                        continue;
                    }
                    let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    let Ok(meta) = entry.metadata() else {
                        continue;
                    };
                    let ext = p
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.to_ascii_lowercase())
                        .unwrap_or_default();

                    if ext == "dll" {
                        let vi = read_pe_version(&p).unwrap_or_default();
                        sfse_dlls_map.insert(
                            name.to_ascii_lowercase(),
                            SfseDllEntry {
                                name: name.to_string(),
                                source: layer.tag.clone(),
                                file_version: vi.file_version,
                                product_version: vi.product_version,
                                bytes: meta.len(),
                                mtime: fmt_mtime_utc(&meta),
                            },
                        );
                    } else if matches!(ext.as_str(), "ini" | "toml" | "json") {
                        sfse_configs_map.insert(
                            name.to_ascii_lowercase(),
                            FileEntry {
                                name: name.to_string(),
                                source: layer.tag.clone(),
                                bytes: meta.len(),
                                mtime: fmt_mtime_utc(&meta),
                            },
                        );
                        if name.eq_ignore_ascii_case("StarfieldEngineFixes.ini") {
                            engine_fixes_ini_path = Some(p.clone());
                        } else if name.eq_ignore_ascii_case("StarfieldEngineFixesCustom.ini") {
                            engine_fixes_custom_ini_path = Some(p.clone());
                        } else if is_generic_sfse_custom_override_filename(name) {
                            sfse_custom_override_paths.insert(
                                name.to_ascii_lowercase(),
                                (name.to_string(), p.clone()),
                            );
                        }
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
                if let (Ok(rel), Ok(meta)) = (entry.path().strip_prefix(&layer.path), entry.metadata()) {
                    let rel_str = rel.to_string_lossy().replace('\\', "/");
                    loose_files_map.insert(
                        rel_str.to_ascii_lowercase(),
                        LooseFileEntry {
                            source: layer.tag.clone(),
                            path: rel_str,
                            bytes: meta.len(),
                            mtime: fmt_mtime_utc(&meta),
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

    let redacted_ini = custom_ini.as_ref().is_some_and(|i| i.redacted)
        || prefs_ini.as_ref().is_some_and(|i| i.redacted)
        || sef_merged.redacted
        || sfse_custom_redacted;

    let snapshot = EnvironmentSnapshot {
        schema_version: 2,
        mod_manager: layout.mod_manager,
        active_profile: layout.active_profile.clone(),
        starfield_exe_version,
        managed_mod_names: layout.managed_mod_names.clone(),
        plugins_txt_entries,
        starfield_ccc_entries,
        data_plugin_files: data_plugins_map.into_values().collect(),
        sfse_dll_plugins: sfse_dlls_map.into_values().collect(),
        sfse_plugin_configs: sfse_configs_map.into_values().collect(),
        loose_tracked_files: loose_files_map.into_values().collect(),
        loose_summary_only_counts: loose_summary,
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
    let map_loose = |list: &[LooseFileEntry]| -> BTreeMap<String, String> {
        list.iter()
            .map(|f| (f.path.clone(), format!("{}|{}|{}", f.source, f.bytes, f.mtime)))
            .collect()
    };

    EnvironmentDiff {
        plugins_txt_added,
        plugins_txt_removed,
        managed_mods_changed,
        sfse_dlls_changed: compare_sig_maps(&map_dlls(&prev.sfse_dll_plugins), &map_dlls(&curr.sfse_dll_plugins)),
        sfse_configs_changed: compare_sig_maps(
            &map_files(&prev.sfse_plugin_configs),
            &map_files(&curr.sfse_plugin_configs),
        ),
        data_plugins_changed: compare_sig_maps(
            &map_files(&prev.data_plugin_files),
            &map_files(&curr.data_plugin_files),
        ),
        loose_files_changed: compare_sig_maps(
            &map_loose(&prev.loose_tracked_files),
            &map_loose(&curr.loose_tracked_files),
        ),
    }
}
