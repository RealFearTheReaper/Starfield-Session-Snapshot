use chrono::{DateTime, Local, Utc};
use fs2::FileExt;
use sf_snapshot_core::collector::{run_collection, CollectOutcome, CollectRequest};
use sf_snapshot_core::config::AppConfig;
use std::collections::{BTreeMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use sysinfo::{ProcessesToUpdate, System};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatcherStatus {
    Idle,
    Paused,
    GameRunning { pid: u32, started_utc: DateTime<Utc> },
    Collecting,
    Error(String),
}

impl WatcherStatus {
    pub fn label(&self) -> String {
        match self {
            Self::Idle => "Idle (Watching for Starfield)".to_string(),
            Self::Paused => "Paused".to_string(),
            Self::GameRunning { pid, .. } => format!("Starfield Running (PID {})", pid),
            Self::Collecting => "Collecting Snapshot...".to_string(),
            Self::Error(e) => format!("Error: {}", e),
        }
    }
}

#[derive(Debug, Clone)]
pub enum CollectPopupState {
    Hidden,
    Running,
    Finished {
        ok: bool,
        skipped: bool,
        headline: String,
        details: String,
        session_id: Option<String>,
        session_dir: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateUiStatus {
    #[default]
    Idle,
    Checking,
    UpToDate {
        latest_version: Option<String>,
        checked_utc: Option<DateTime<Utc>>,
        from_cache: bool,
    },
    Available {
        release: sf_snapshot_core::updater::ReleaseInfo,
        checked_utc: Option<DateTime<Utc>>,
        from_cache: bool,
    },
    Error {
        message: String,
        checked_utc: Option<DateTime<Utc>>,
    },
}

impl UpdateUiStatus {
    pub fn checked_utc(&self) -> Option<DateTime<Utc>> {
        match self {
            Self::UpToDate { checked_utc, .. }
            | Self::Available { checked_utc, .. }
            | Self::Error { checked_utc, .. } => *checked_utc,
            Self::Idle | Self::Checking => None,
        }
    }
}

pub struct SharedWatcherState {
    pub status: WatcherStatus,
    pub last_message: String,
    pub last_message_seq: u64,
    pub logs: VecDeque<String>,
    pub config: AppConfig,
    pub config_path: PathBuf,
    pub sessions_dirty: bool,
    pub collect_popup: CollectPopupState,
    pub pending_bundle_latest: bool,
    pub update_status: UpdateUiStatus,
    pub pending_open_update_panel: bool,
    pub pending_manual_update_check: bool,
    pub last_manual_update_check: Option<std::time::Instant>,
}

impl SharedWatcherState {
    pub fn new(config: AppConfig, config_path: PathBuf) -> Self {
        let mut st = Self {
            status: WatcherStatus::Idle,
            last_message: "Ready.".to_string(),
            last_message_seq: 0,
            logs: VecDeque::with_capacity(100),
            config,
            config_path,
            sessions_dirty: true,
            collect_popup: CollectPopupState::Hidden,
            pending_bundle_latest: false,
            update_status: UpdateUiStatus::Idle,
            pending_open_update_panel: false,
            pending_manual_update_check: false,
            last_manual_update_check: None,
        };
        st.hydrate_cached_update_status();
        st
    }

    pub fn push_log(&mut self, msg: impl Into<String>) {
        let m = msg.into();
        let line = format!("[{}] {}", Local::now().format("%H:%M:%S"), m);
        self.last_message = m;
        self.last_message_seq = self.last_message_seq.wrapping_add(1);
        if self.logs.len() >= 100 {
            self.logs.pop_front();
        }
        self.logs.push_back(line);
    }

    pub fn hydrate_cached_update_status(&mut self) {
        if matches!(self.update_status, UpdateUiStatus::Checking) {
            return;
        }
        if let Some(outcome) = sf_snapshot_core::updater::cached_update_outcome(
            env!("CARGO_PKG_VERSION"),
            &self.config_path,
        ) {
            self.apply_update_outcome(outcome, false);
        }
    }

    pub fn apply_update_outcome(
        &mut self,
        outcome: sf_snapshot_core::updater::UpdateCheckOutcome,
        log_result: bool,
    ) {
        match outcome {
            sf_snapshot_core::updater::UpdateCheckOutcome::UpToDate {
                current_version,
                latest_version,
                checked_utc,
                from_cache,
            } => {
                self.update_status = UpdateUiStatus::UpToDate {
                    latest_version: latest_version.clone(),
                    checked_utc,
                    from_cache,
                };
                if log_result {
                    let ts_suffix = checked_utc
                        .map(|ts| {
                            format!(
                                " · verified {}",
                                ts.with_timezone(&Local).format("%H:%M:%S")
                            )
                        })
                        .unwrap_or_default();
                    let detail = match latest_version.as_deref() {
                        Some(lv) => {
                            format!("v{} · GitHub latest v{}{}", current_version, lv, ts_suffix)
                        }
                        None => format!("v{}{}", current_version, ts_suffix),
                    };
                    self.push_log(format!("Update check: up to date ({}).", detail));
                }
            }
            sf_snapshot_core::updater::UpdateCheckOutcome::UpdateAvailable {
                release,
                checked_utc,
                from_cache,
                ..
            } => {
                let ver = release.version.clone();
                self.update_status = UpdateUiStatus::Available {
                    release,
                    checked_utc,
                    from_cache,
                };
                if log_result || !from_cache {
                    let ts_suffix = checked_utc
                        .map(|ts| {
                            format!(
                                " (verified {})",
                                ts.with_timezone(&Local).format("%H:%M:%S")
                            )
                        })
                        .unwrap_or_default();
                    self.push_log(format!("Update available: v{}{}.", ver, ts_suffix));
                }
            }
            sf_snapshot_core::updater::UpdateCheckOutcome::Failed(msg) => {
                let now_utc = Utc::now();
                self.update_status = UpdateUiStatus::Error {
                    message: msg.clone(),
                    checked_utc: Some(now_utc),
                };
                if log_result {
                    self.push_log(format!(
                        "Update check failed ({}): {}",
                        now_utc.with_timezone(&Local).format("%H:%M:%S"),
                        msg
                    ));
                }
            }
        }
    }
}

pub struct InstanceLock {
    _file: File,
}

pub fn acquire_single_instance_lock() -> Option<InstanceLock> {
    let lock_path = AppConfig::default_config_path()
        .parent()
        .map(|p| p.join("instance.lock"))
        .unwrap_or_else(|| PathBuf::from("sf-snapshot.lock"));
    if let Some(parent) = lock_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .ok()?;
    file.try_lock_exclusive().ok()?;
    Some(InstanceLock { _file: file })
}

pub fn refresh_process_names(sys: &mut System) {
    #[cfg(windows)]
    {
        sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            sysinfo::ProcessRefreshKind::nothing(),
        );
    }
    #[cfg(not(windows))]
    {
        sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            sysinfo::ProcessRefreshKind::nothing()
                .with_exe(sysinfo::UpdateKind::OnlyIfNotSet)
                .with_cmd(sysinfo::UpdateKind::OnlyIfNotSet),
        );
    }
}

fn find_starfield_pid(sys: &System) -> Option<u32> {
    for (pid, proc_) in sys.processes() {
        let name = proc_.name().to_string_lossy().to_ascii_lowercase();
        if name == "starfield.exe" || name == "starfield" {
            return Some(pid.as_u32());
        }
        #[cfg(not(windows))]
        {
            // Under Linux/Proton, Starfield.exe may appear in the command line of wine64-preloader
            if proc_
                .cmd()
                .iter()
                .any(|arg| arg.to_string_lossy().to_ascii_lowercase().contains("starfield.exe"))
            {
                return Some(pid.as_u32());
            }
        }
    }
    None
}

pub fn normalize_process_target(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() {
        return String::new();
    }
    // If the user pasted or browsed a full path (Windows or Unix), extract the executable filename
    trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(trimmed)
        .trim()
        .to_string()
}

#[cfg(any(not(windows), test))]
fn candidate_matches_target(candidate_raw: &str, t_low: &str, t_stem: &str) -> bool {
    let norm = normalize_process_target(candidate_raw);
    if norm.is_empty() {
        return false;
    }
    let c_low = norm.to_ascii_lowercase();
    c_low == t_low || c_low.trim_end_matches(".exe") == t_stem
}

fn process_matches_target(p: &sysinfo::Process, t_low: &str, t_stem: &str) -> bool {
    let n = p.name().to_string_lossy().to_ascii_lowercase();
    if n == t_low || n.trim_end_matches(".exe") == t_stem {
        return true;
    }
    #[cfg(not(windows))]
    {
        // Linux /proc/<pid>/comm truncates process.name() to 15 bytes (TASK_COMM_LEN - 1),
        // and Wine/Proton sets process.name() to wine64-preloader while passing the .exe in cmd().
        if let Some(exe_name) = p.exe().and_then(|e| e.file_name()) {
            let e_low = exe_name.to_string_lossy().to_ascii_lowercase();
            if e_low == t_low || e_low.trim_end_matches(".exe") == t_stem {
                return true;
            }
        }
        if p.cmd().iter().any(|arg| {
            let s = arg.to_string_lossy();
            !s.starts_with('-') && candidate_matches_target(&s, t_low, t_stem)
        }) {
            return true;
        }
    }
    false
}

pub fn snapshot_watched_processes(sys: &System, names: &[String]) -> BTreeMap<String, bool> {
    let mut states = BTreeMap::new();
    for target in names {
        let norm = normalize_process_target(target);
        let t_low = norm.to_ascii_lowercase();
        if t_low.is_empty() {
            continue;
        }
        let t_stem = t_low.trim_end_matches(".exe");
        let running = sys
            .processes()
            .values()
            .any(|p| process_matches_target(p, &t_low, t_stem));
        states.insert(norm, running);
    }
    states
}

#[derive(Debug, Clone, Default)]
pub struct SessionTelemetryMeta {
    pub papyrus_full_log: bool,
    pub papyrus_full_bytes: u64,
    pub jsonl_files: Vec<String>,
    pub truncation_notes: Vec<String>,
}

pub fn read_session_telemetry(session_dir: &Path) -> SessionTelemetryMeta {
    let manifest_path = session_dir.join("MANIFEST.json");
    let Ok(raw) = std::fs::read_to_string(&manifest_path) else {
        return SessionTelemetryMeta::default();
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return SessionTelemetryMeta::default();
    };

    let mut meta = SessionTelemetryMeta {
        papyrus_full_log: val
            .get("papyrus_full_log_captured")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        ..Default::default()
    };

    if let Some(files) = val.get("files").and_then(|v| v.as_array()) {
        for f in files {
            let Some(rel) = f.get("relative_path").and_then(|v| v.as_str()) else {
                continue;
            };
            if rel.eq_ignore_ascii_case("logs/Papyrus.0.log") {
                meta.papyrus_full_log = true;
                meta.papyrus_full_bytes = f.get("bytes").and_then(|v| v.as_u64()).unwrap_or(0);
            }
            if rel.to_ascii_lowercase().ends_with(".jsonl") {
                meta.jsonl_files.push(rel.to_string());
            }
        }
    }

    if let Some(notes) = val.get("truncation_notes").and_then(|v| v.as_array()) {
        for n in notes {
            if let Some(text) = n.get("note").and_then(|v| v.as_str()) {
                meta.truncation_notes.push(text.to_string());
            }
        }
    }

    meta
}

pub fn trigger_manual_collection(
    shared: &Arc<Mutex<SharedWatcherState>>,
    force: bool,
) -> Result<CollectOutcome, String> {
    let cfg = {
        let mut st = shared.lock().unwrap();
        st.status = WatcherStatus::Collecting;
        if st.config.watcher.show_collect_popup {
            st.collect_popup = CollectPopupState::Running;
        }
        st.push_log("Starting manual snapshot collection...");
        st.config.clone()
    };

    let mut sys = System::new();
    refresh_process_names(&mut sys);
    let watched = snapshot_watched_processes(&sys, &cfg.watcher.watched_processes);

    let req = CollectRequest {
        trigger_source: "manual".to_string(),
        session_start_utc: None,
        watched_process_states: watched,
        force,
    };

    let res = run_collection(&cfg, &req);
    let mut st = shared.lock().unwrap();
    match res {
        Ok(outcome) => {
            st.status = WatcherStatus::Idle;
            st.sessions_dirty = true;
            if outcome.skipped {
                let reason = outcome
                    .skip_reason
                    .clone()
                    .unwrap_or_else(|| "Skipped (no new log changes).".to_string());
                st.push_log(reason.clone());
                if st.config.watcher.show_collect_popup {
                    st.collect_popup = CollectPopupState::Finished {
                        ok: true,
                        skipped: true,
                        headline: "Snapshot Skipped".to_string(),
                        details: reason,
                        session_id: None,
                        session_dir: None,
                    };
                }
            } else {
                let sid = outcome.session_id.clone().unwrap_or_else(|| "session".to_string());
                let telem = outcome
                    .session_dir
                    .as_deref()
                    .map(read_session_telemetry)
                    .unwrap_or_default();
                let pap_full_label = if telem.papyrus_full_log {
                    if telem.truncation_notes.iter().any(|n| n.contains("Papyrus.0.log")) {
                        "Captured (50 MB tail)"
                    } else {
                        "Captured"
                    }
                } else {
                    "Digest only"
                };
                let details = format!(
                    "Session: {}\nEnv Fingerprint: {}\nCrash Logs: {} | Papyrus Errors: {} | Media: {}\nFull Papyrus.0.log: {} | Telemetry (.jsonl): {}",
                    sid,
                    outcome.env_fingerprint.as_deref().unwrap_or("unknown"),
                    outcome.crash_count,
                    outcome.papyrus_errors,
                    outcome.media_count,
                    pap_full_label,
                    telem.jsonl_files.len()
                );
                let extra_tag = match (telem.papyrus_full_log, telem.jsonl_files.len()) {
                    (true, j) if j > 0 => format!(", full Papyrus + {} .jsonl", j),
                    (true, _) => ", full Papyrus".to_string(),
                    (false, j) if j > 0 => format!(", {} .jsonl", j),
                    _ => String::new(),
                };
                st.push_log(format!(
                    "Collected {} (crashes: {}, papyrus: {}, media: {}{})",
                    sid, outcome.crash_count, outcome.papyrus_errors, outcome.media_count, extra_tag
                ));
                if st.config.watcher.show_collect_popup {
                    st.collect_popup = CollectPopupState::Finished {
                        ok: true,
                        skipped: false,
                        headline: "Snapshot Verified & Saved".to_string(),
                        details,
                        session_id: outcome.session_id.clone(),
                        session_dir: outcome.session_dir.clone(),
                    };
                }
            }
            Ok(outcome)
        }
        Err(e) => {
            let msg = format!("Collection failed: {}", e);
            st.status = WatcherStatus::Error(msg.clone());
            st.push_log(msg.clone());
            if st.config.watcher.show_collect_popup {
                st.collect_popup = CollectPopupState::Finished {
                    ok: false,
                    skipped: false,
                    headline: "Snapshot Failed".to_string(),
                    details: msg.clone(),
                    session_id: None,
                    session_dir: None,
                };
            }
            Err(msg)
        }
    }
}

pub fn spawn_watcher_thread(
    shared: Arc<Mutex<SharedWatcherState>>,
    paused: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    on_state_change: Option<Arc<dyn Fn() + Send + Sync>>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let notify = || {
            if let Some(ref cb) = on_state_change {
                cb();
            }
        };
        let mut sys = System::new();
        while !shutdown.load(Ordering::Relaxed) {
            let poll_secs = {
                let st = shared.lock().unwrap();
                st.config.watcher.poll_seconds.max(2)
            };

            if paused.load(Ordering::Relaxed) {
                let transitioned = {
                    let mut st = shared.lock().unwrap();
                    if st.status != WatcherStatus::Paused {
                        st.status = WatcherStatus::Paused;
                        true
                    } else {
                        false
                    }
                };
                if transitioned {
                    notify();
                }
                thread::sleep(Duration::from_secs(1));
                continue;
            }

            refresh_process_names(&mut sys);
            if let Some(pid) = find_starfield_pid(&sys) {
                let started_utc = Utc::now();
                let watched_names = {
                    let mut st = shared.lock().unwrap();
                    st.status = WatcherStatus::GameRunning { pid, started_utc };
                    st.push_log(format!("Detected Starfield (PID {}). Watching for exit...", pid));
                    st.config.watcher.watched_processes.clone()
                };
                notify();
                let watched_states = snapshot_watched_processes(&sys, &watched_names);

                // Poll lightly until Starfield exits
                while !shutdown.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_secs(2));
                    refresh_process_names(&mut sys);
                    if find_starfield_pid(&sys).is_none() {
                        break;
                    }
                }

                if shutdown.load(Ordering::Relaxed) {
                    break;
                }

                let duration_sec = (Utc::now() - started_utc).num_seconds().max(0);
                let cfg = {
                    let mut st = shared.lock().unwrap();
                    st.status = WatcherStatus::Collecting;
                    st.push_log(format!(
                        "Starfield exited after {}s. Collecting session snapshot...",
                        duration_sec
                    ));
                    st.config.clone()
                };
                notify();

                let req = CollectRequest {
                    trigger_source: "watcher_on_exit".to_string(),
                    session_start_utc: Some(started_utc),
                    watched_process_states: watched_states,
                    force: false,
                };

                match run_collection(&cfg, &req) {
                    Ok(outcome) => {
                        {
                            let mut st = shared.lock().unwrap();
                            st.status = WatcherStatus::Idle;
                            st.sessions_dirty = true;
                            if outcome.skipped {
                                st.push_log(
                                    outcome
                                        .skip_reason
                                        .unwrap_or_else(|| "Skipped (no new log changes).".to_string()),
                                );
                            } else {
                                let telem = outcome
                                    .session_dir
                                    .as_deref()
                                    .map(read_session_telemetry)
                                    .unwrap_or_default();
                                let extra_tag = match (telem.papyrus_full_log, telem.jsonl_files.len()) {
                                    (true, j) if j > 0 => format!(", full Papyrus + {} .jsonl", j),
                                    (true, _) => ", full Papyrus".to_string(),
                                    (false, j) if j > 0 => format!(", {} .jsonl", j),
                                    _ => String::new(),
                                };
                                st.push_log(format!(
                                    "Captured {} (crashes: {}, papyrus: {}, media: {}{})",
                                    outcome.session_id.as_deref().unwrap_or("session"),
                                    outcome.crash_count,
                                    outcome.papyrus_errors,
                                    outcome.media_count,
                                    extra_tag
                                ));
                            }
                        }
                        notify();
                    }
                    Err(e) => {
                        {
                            let mut st = shared.lock().unwrap();
                            let msg = format!("Collection failed: {}", e);
                            st.status = WatcherStatus::Error(msg.clone());
                            st.push_log(msg);
                        }
                        notify();
                    }
                }

                thread::sleep(Duration::from_secs(3));
            } else {
                let transitioned = {
                    let mut st = shared.lock().unwrap();
                    if matches!(st.status, WatcherStatus::Paused | WatcherStatus::GameRunning { .. }) {
                        st.status = WatcherStatus::Idle;
                        true
                    } else {
                        false
                    }
                };
                if transitioned {
                    notify();
                }
                for _ in 0..poll_secs {
                    if shutdown.load(Ordering::Relaxed) || paused.load(Ordering::Relaxed) {
                        break;
                    }
                    thread::sleep(Duration::from_secs(1));
                }
            }
        }
    })
}

pub fn spawn_update_check_thread(
    shared: Arc<Mutex<SharedWatcherState>>,
    shutdown: Arc<AtomicBool>,
    delay_secs: u64,
    force_network: bool,
    on_done: Option<Arc<dyn Fn(bool) + Send + Sync>>,
) {
    thread::spawn(move || {
        for _ in 0..delay_secs {
            if shutdown.load(Ordering::Relaxed) {
                return;
            }
            thread::sleep(Duration::from_secs(1));
        }
        if shutdown.load(Ordering::Relaxed) {
            return;
        }

        let config_path = {
            let mut st = shared.lock().unwrap();
            if !force_network && !st.config.updates.check_on_startup {
                return;
            }
            if force_network {
                st.update_status = UpdateUiStatus::Checking;
            }
            st.config_path.clone()
        };

        let outcome = sf_snapshot_core::updater::check_for_updates(
            env!("CARGO_PKG_VERSION"),
            &config_path,
            force_network,
        );

        let should_wake_ui = match &outcome {
            sf_snapshot_core::updater::UpdateCheckOutcome::UpdateAvailable { .. } => true,
            sf_snapshot_core::updater::UpdateCheckOutcome::UpToDate { from_cache, .. } => {
                force_network || !*from_cache
            }
            sf_snapshot_core::updater::UpdateCheckOutcome::Failed(_) => force_network,
        };
        {
            let mut st = shared.lock().unwrap();
            st.apply_update_outcome(outcome, force_network);
        }

        if let Some(cb) = on_done {
            cb(should_wake_ui);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{
        find_starfield_pid, normalize_process_target, refresh_process_names,
        snapshot_watched_processes,
    };
    use sysinfo::System;

    #[test]
    fn test_candidate_matches_target_handles_long_names_and_proton_paths() {
        assert!(super::candidate_matches_target(
            "/home/runner/work/target/debug/deps/sf_snapshot-364c396d9a71299b",
            "sf_snapshot-364c396d9a71299b",
            "sf_snapshot-364c396d9a71299b"
        ));
        assert!(super::candidate_matches_target(
            r"Z:\Games\ModOrganizer\ModOrganizer.exe",
            "modorganizer.exe",
            "modorganizer"
        ));
        assert!(!super::candidate_matches_target(
            "--config=ModOrganizer.exe",
            "modorganizer.exe",
            "modorganizer"
        ));
    }

    #[test]
    fn test_normalize_process_target_handles_full_paths_and_names() {
        assert_eq!(
            normalize_process_target(r"C:\Games\Steam\steamapps\common\Starfield\Data\Tool\Helper.exe"),
            "Helper.exe"
        );
        assert_eq!(normalize_process_target("/usr/bin/helper"), "helper");
        assert_eq!(normalize_process_target("CompanionApp"), "CompanionApp");
    }

    #[test]
    fn test_refresh_process_names_populates_current_process() {
        let mut sys = System::new();
        refresh_process_names(&mut sys);
        assert!(
            !sys.processes().is_empty(),
            "expected at least one running process after refresh_process_names"
        );

        let self_exe = std::env::current_exe()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .expect("current test executable should have a filename");
        let sentinel = "definitely_nonexistent_sf_snapshot_sentinel_9f8e7d.exe".to_string();

        let watched = snapshot_watched_processes(&sys, &[self_exe.clone(), sentinel.clone()]);
        assert_eq!(
            watched.get(&self_exe),
            Some(&true),
            "expected current test process '{}' to be detected via refresh_process_names",
            self_exe
        );
        assert_eq!(watched.get(&sentinel), Some(&false));

        // Smoke check find_starfield_pid does not panic on minimal process refresh
        let _ = find_starfield_pid(&sys);
    }
}
