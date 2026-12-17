use crate::config::PrivacyConfig;
use crate::redact::redact_text;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct ParsedIni {
    pub sections: BTreeMap<String, BTreeMap<String, String>>,
    pub redacted: bool,
}

#[derive(Debug, Clone, Default)]
pub struct MergedIni {
    pub sections: BTreeMap<String, BTreeMap<String, String>>,
    pub overrides: BTreeMap<String, BTreeMap<String, String>>,
    pub redacted: bool,
}

fn parse_ini_str(
    raw: &str,
    allowed_sections: &[&str],
    default_section: &str,
    privacy: &PrivacyConfig,
) -> ParsedIni {
    let san = redact_text(raw, privacy);
    let mut sections: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut current = default_section.to_string();

    for line in san.text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(';') || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') && trimmed.len() >= 2 {
            current = trimmed[1..trimmed.len() - 1].trim().to_string();
            continue;
        }
        if !allowed_sections.is_empty()
            && !allowed_sections
                .iter()
                .any(|s| s.eq_ignore_ascii_case(&current))
        {
            continue;
        }
        if let Some(eq_idx) = trimmed.find('=') {
            let k = trimmed[..eq_idx].trim();
            let v = trimmed[eq_idx + 1..].trim();
            if !k.is_empty() {
                sections
                    .entry(current.clone())
                    .or_default()
                    .insert(k.to_string(), v.to_string());
            }
        }
    }

    ParsedIni {
        sections,
        redacted: san.redacted,
    }
}

pub fn parse_filtered_ini(
    path: &Path,
    allowed_sections: &[&str],
    privacy: &PrivacyConfig,
) -> Option<ParsedIni> {
    let raw = fs::read_to_string(path).ok()?;
    Some(parse_ini_str(&raw, allowed_sections, "_ROOT_", privacy))
}

pub fn parse_ini_or_toml_kv(
    path: &Path,
    max_bytes: u64,
    default_section: &str,
    privacy: &PrivacyConfig,
) -> Option<ParsedIni> {
    let f = File::open(path).ok()?;
    let mut buf = Vec::new();
    f.take(max_bytes).read_to_end(&mut buf).ok()?;
    let raw = String::from_utf8_lossy(&buf);
    Some(parse_ini_str(&raw, &[], default_section, privacy))
}

pub fn parse_compact_ini_or_toml_settings(
    path: &Path,
    max_bytes: u64,
    max_entries: usize,
    max_value_chars: usize,
    privacy: &PrivacyConfig,
) -> Option<(BTreeMap<String, String>, bool)> {
    let len = fs::metadata(path).ok()?.len();
    if len == 0 || len > max_bytes || max_entries == 0 {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    if bytes.len() as u64 > max_bytes {
        return None;
    }
    if bytes
        .iter()
        .any(|&b| b == 0 || (b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r')))
    {
        return None;
    }

    let lossy = String::from_utf8_lossy(&bytes);
    let text = lossy.strip_prefix('\u{FEFF}').unwrap_or(&lossy);
    let parsed = parse_ini_str(text, &[], "root", privacy);

    let mut out = BTreeMap::new();
    'outer: for (sec, entries) in parsed.sections {
        for (k, v) in entries {
            let flat_key = if sec == "root" {
                k
            } else {
                format!("{}.{}", sec, k)
            };
            let flat_val = if v.chars().count() > max_value_chars {
                let prefix: String = v.chars().take(max_value_chars).collect();
                format!("{}...", prefix)
            } else {
                v
            };
            out.insert(flat_key, flat_val);
            if out.len() >= max_entries {
                break 'outer;
            }
        }
    }

    if out.is_empty() {
        None
    } else {
        Some((out, parsed.redacted))
    }
}

pub fn merge_ini_case_insensitive(
    base: Option<ParsedIni>,
    override_ini: Option<ParsedIni>,
) -> MergedIni {
    let mut redacted = false;
    let mut sections: BTreeMap<String, BTreeMap<String, String>> = match base {
        Some(b) => {
            redacted |= b.redacted;
            b.sections
        }
        None => BTreeMap::new(),
    };
    let mut overrides: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();

    if let Some(ov) = override_ini {
        redacted |= ov.redacted;
        for (ov_sec, ov_entries) in ov.sections {
            let target_sec = sections
                .keys()
                .find(|k| k.eq_ignore_ascii_case(&ov_sec))
                .cloned()
                .unwrap_or(ov_sec);

            let sec_map = sections.entry(target_sec.clone()).or_default();
            let ov_sec_map = overrides.entry(target_sec).or_default();

            for (ov_key, ov_val) in ov_entries {
                let target_key = sec_map
                    .keys()
                    .find(|k| k.eq_ignore_ascii_case(&ov_key))
                    .cloned()
                    .unwrap_or(ov_key);
                sec_map.insert(target_key.clone(), ov_val.clone());
                ov_sec_map.insert(target_key, ov_val);
            }
        }
    }

    MergedIni {
        sections,
        overrides,
        redacted,
    }
}

pub fn parse_engine_fixes_crash_dir(sef_ini_path: &Path, game_root: Option<&Path>) -> Option<PathBuf> {
    let raw = fs::read_to_string(sef_ini_path).ok()?;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(';') || trimmed.starts_with('#') {
            continue;
        }
        if let Some(eq_idx) = trimmed.find('=') {
            let key = trimmed[..eq_idx].trim();
            if key.eq_ignore_ascii_case("sDetailedCrashLoggerSaveLocation") {
                let val_raw = trimmed[eq_idx + 1..].trim();
                let val = val_raw
                    .split([';', '#'])
                    .next()
                    .unwrap_or("")
                    .trim()
                    .trim_matches('"')
                    .trim_matches('\'');
                if val.is_empty() {
                    return None;
                }
                let p = PathBuf::from(val);
                if p.is_absolute() {
                    return Some(p);
                }
                if let Some(gr) = game_root {
                    return Some(gr.join(p));
                }
                return Some(p);
            }
        }
    }
    None
}
