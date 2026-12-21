pub mod bundle;
pub mod collector;
pub mod config;
pub mod discovery;
pub mod env_snapshot;
pub mod ini;
pub mod media;
pub mod mod_organizer;
pub mod papyrus;
pub mod pe_version;
pub mod redact;
pub mod retention;
pub mod updater;

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use config::{AppConfig, ModManagerKind, PrivacyConfig};
    use std::collections::BTreeSet;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn test_secret_and_username_redaction() {
        let raw = "api_key = sk-1234567890abcdefghij1234\nPath: C:\\Users\\Alice\\Documents\\My Games\\Starfield";
        let default_priv = PrivacyConfig::default();
        assert!(!default_priv.scrub_usernames); // local snapshots retain paths by default
        assert!(config::ExportConfig::default().zip_scrub_usernames_default); // ZIP bundles scrub by default
        let res = redact::redact_text(raw, &default_priv);
        assert!(res.redacted);
        assert!(res.text.contains("<REDACTED>"));
        assert!(res.text.contains("Alice"));

        let scrub_priv = PrivacyConfig {
            scrub_usernames: true,
            extra_redact_terms: vec![],
        };
        let res2 = redact::redact_text(raw, &scrub_priv);
        assert!(res2.text.contains("<REDACTED>"));
        assert!(res2.text.contains("C:\\Users\\<USER>\\Documents"));
        assert!(!res2.text.contains("Alice"));
    }

    #[test]
    fn test_papyrus_digest_dual_timestamps_and_stack_dumps() {
        let log = "\
[12/01/2026 - 08:15:01PM] VM is freezing...
[12/01/2026 - 08:15:02PM] VM is thawing...
[08:15:03] error: Cannot call Foo() on a None object, aborting function call
stack:
    [ (00012345)].MyMod:CoolScript.DoStuff() - \"MyMod:CoolScript.psc\" Line 42
[08:15:04] error: Cannot call Foo() on a None object, aborting function call
stack:
    [ (00099999)].MyMod:CoolScript.DoStuff() - \"MyMod:CoolScript.psc\" Line 42
[08:15:05] Dumping stack 123:
    Frame 0: [ (00012345)].GlowTracker.OnKill()
";
        let d = papyrus::build_papyrus_digest_from_str(log, log.len() as u64, &PrivacyConfig::default());
        assert_eq!(d.vm_freeze_count, 1);
        assert_eq!(d.vm_thaw_count, 1);
        assert_eq!(d.error_count, 2);
        assert_eq!(d.unique_signatures, 1);
        assert_eq!(d.top_signatures[0].count, 2);
        assert_eq!(d.top_signatures[0].top_frame, "MyMod:CoolScript.DoStuff()");
        assert_eq!(d.stack_dump_count, 1);
        assert_eq!(d.stack_dump_top_scripts[0].frame, "GlowTracker.OnKill");
    }

    #[test]
    fn test_mo2_virtual_layer_and_end_to_end_collect_and_zip() {
        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let mo2_root = tmp.path().join("MO2");
        let out_root = tmp.path().join("Out");
        let media_dir = tmp.path().join("Captures");

        fs::create_dir_all(game_root.join("Data/SFSE/Plugins")).unwrap();
        fs::create_dir_all(docs_root.join("Logs/Script")).unwrap();
        fs::create_dir_all(docs_root.join("SFSE/Logs")).unwrap();
        fs::create_dir_all(mo2_root.join("mods/ModA/SFSE/Plugins")).unwrap();
        fs::create_dir_all(mo2_root.join("profiles/Default")).unwrap();
        fs::create_dir_all(mo2_root.join("overwrite")).unwrap();
        fs::create_dir_all(&media_dir).unwrap();

        fs::write(
            mo2_root.join("ModOrganizer.ini"),
            "[General]\nselected_profile=@ByteArray(Default)\n",
        )
        .unwrap();
        fs::write(mo2_root.join("profiles/Default/modlist.txt"), "+ModA\n-DisabledMod\n").unwrap();
        fs::write(mo2_root.join("profiles/Default/plugins.txt"), "*ModA.esm\n").unwrap();
        fs::write(mo2_root.join("mods/ModA/ModA.esm"), b"TES4").unwrap();
        fs::write(
            mo2_root.join("profiles/Default/starfieldcustom.ini"),
            "[Papyrus]\nbEnableLogging=1\n",
        )
        .unwrap();
        fs::write(
            docs_root.join("Logs/Script/Papyrus.0.log"),
            "[10:00:01] warning: Test warning in MyScript.psc\n",
        )
        .unwrap();
        // Benign _crash.log should be ignored, real crash log should be captured
        fs::write(
            game_root.join("Data/SFSE/Plugins/_crash.log"),
            "CrashHandler installed\n",
        )
        .unwrap();
        fs::write(
            game_root.join("Data/SFSE/Plugins/crash-2026-12-04.log"),
            "Unhandled exception at 0x14000000\n",
        )
        .unwrap();
        fs::write(media_dir.join("Starfield_shot.png"), b"\x89PNG\r\n\x1a\n").unwrap();

        let mut cfg = AppConfig::default();
        cfg.paths.game_root = Some(game_root);
        cfg.paths.docs_root = Some(docs_root);
        cfg.paths.output_root = Some(out_root.clone());
        cfg.mod_manager.kind = ModManagerKind::Mo2;
        cfg.mod_manager.mo2_instance_dir = Some(mo2_root);
        cfg.watcher.settle_seconds = 0;
        cfg.watcher.max_wait_seconds = 0;
        cfg.media.auto_detect_dirs = false;
        cfg.media.watch_dirs = vec![media_dir];
        cfg.export.auto_zip_on_exit = true;

        let req = collector::CollectRequest {
            trigger_source: "unit_test".to_string(),
            session_start_utc: Some(Utc::now() - chrono::Duration::minutes(1)),
            watched_process_states: Default::default(),
            force: true,
        };

        let outcome = collector::run_collection(&cfg, &req).unwrap();
        assert!(!outcome.skipped);
        assert_eq!(outcome.crash_count, 1); // benign _crash.log filtered!
        assert_eq!(outcome.media_count, 1);
        assert!(outcome.auto_zip_path.as_ref().is_some_and(|p| p.exists()));

        let sessions = retention::list_sessions(&out_root, &BTreeSet::new());
        assert_eq!(sessions.len(), 1);
    }

    #[test]
    fn test_retention_archives_and_respects_pins() {
        let tmp = tempdir().unwrap();
        let out_root = tmp.path();
        for sid in [
            "session_2026-01-01_100000",
            "session_2026-01-02_100000",
            "session_2026-01-03_100000",
        ] {
            let sdir = out_root.join("sessions").join(sid);
            fs::create_dir_all(&sdir).unwrap();
            fs::write(sdir.join("SESSION_SUMMARY.md"), "# test\n").unwrap();
            fs::write(sdir.join("MANIFEST.json"), "{}").unwrap();
        }
        let mut pinned = BTreeSet::new();
        pinned.insert("session_2026-01-01_100000".to_string());

        let rcfg = config::RetentionConfig {
            max_active_sessions: 1,
            archive_after_days: 0,
            auto_archive_overflow: true,
            delete_after_days: 0,
            max_total_sessions: 3,
            ..Default::default()
        };

        let rep = retention::apply_retention(out_root, &rcfg, &pinned);
        assert_eq!(rep.archived_count, 1); // 2026-01-02 archived; 2026-01-01 pinned & untouched; 2026-01-03 kept active
        assert!(out_root.join("sessions/session_2026-01-01_100000").exists());
        assert!(out_root.join("archive/session_2026-01-02_100000.zip").exists());
        assert!(out_root.join("sessions/session_2026-01-03_100000").exists());
    }

    #[test]
    fn test_media_recursive_monthly_subfolders_and_dedup() {
        let tmp = tempdir().unwrap();
        let sharex_root = tmp.path().join("ShareX/Screenshots");
        let monthly = sharex_root.join("2026-12");
        let session_dir = tmp.path().join("session_test");
        fs::create_dir_all(&monthly).unwrap();
        fs::create_dir_all(&session_dir).unwrap();
        fs::write(monthly.join("Starfield_capture.png"), b"\x89PNG\r\n\x1a\n").unwrap();

        let cfg = config::MediaConfig::default();
        assert!(cfg.scan_subfolders);
        let now = Utc::now();
        // Pass BOTH parent and monthly subfolder to verify deduplication
        let found = media::collect_session_media(
            &session_dir,
            &[sharex_root, monthly],
            now - chrono::Duration::minutes(5),
            now,
            &cfg,
            false,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].file_name, "Starfield_capture.png");
        assert_eq!(found[0].mode, "copied");
    }

    #[test]
    fn test_config_zero_retention_persists_across_reload() {
        let tmp = tempdir().unwrap();
        let cfg_path = tmp.path().join("config.toml");
        let mut cfg = AppConfig::default();
        cfg.retention.max_active_sessions = 150;
        cfg.retention.archive_after_days = 0;
        cfg.retention.max_total_sessions = 0;
        cfg.retention.delete_after_days = 0;
        cfg.retention.max_disk_mb = 0;
        cfg.privacy.scrub_usernames = false;
        cfg.save(&cfg_path).unwrap();

        let reloaded = AppConfig::load_or_default(&cfg_path).unwrap();
        assert_eq!(reloaded.retention.max_active_sessions, 150);
        assert_eq!(reloaded.retention.archive_after_days, 0);
        assert_eq!(reloaded.retention.max_total_sessions, 0);
        assert_eq!(reloaded.retention.delete_after_days, 0);
        assert_eq!(reloaded.retention.max_disk_mb, 0);
        assert!(!reloaded.privacy.scrub_usernames);
    }

    #[test]
    fn test_shared_folder_filters_non_starfield_and_selective_zip() {
        let tmp = tempdir().unwrap();
        let sharex = tmp.path().join("ShareX/Screenshots/2026-12");
        let out_root = tmp.path().join("Out");
        let sid = "session_2026-12-04_120000";
        let sdir = out_root.join("sessions").join(sid);
        fs::create_dir_all(&sharex).unwrap();
        fs::create_dir_all(&sdir).unwrap();
        fs::write(sdir.join("SESSION_SUMMARY.md"), "# test
").unwrap();
        fs::write(sdir.join("MANIFEST.json"), "{}").unwrap();

        // Unrelated desktop screenshot must be skipped; Starfield screenshot must be captured
        fs::write(sharex.join("sf-snapshot_private.png"), b"PNG1").unwrap();
        fs::write(sharex.join("Starfield_2026-12-04.png"), b"PNG2").unwrap();

        let cfg = config::MediaConfig::default();
        let now = Utc::now();
        let found = media::collect_session_media(
            &sdir,
            &[tmp.path().join("ShareX/Screenshots")],
            now - chrono::Duration::minutes(5),
            now,
            &cfg,
            false,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].file_name, "Starfield_2026-12-04.png");

        // Selective ZIP with empty media set excludes media/; with selected set includes only chosen item
        let zip_none = out_root.join("none.zip");
        let empty: BTreeSet<String> = BTreeSet::new();
        bundle::create_shareable_zip_selected(&out_root, sid, &zip_none, Some(&empty), false, true).unwrap();
        let zf = zip::ZipArchive::new(fs::File::open(&zip_none).unwrap()).unwrap();
        assert!((0..zf.len()).all(|i| !zf.name_for_index(i).unwrap().contains("/media/")));

        let zip_one = out_root.join("one.zip");
        let mut chosen = BTreeSet::new();
        chosen.insert("media/Starfield_2026-12-04.png".to_string());
        bundle::create_shareable_zip_selected(&out_root, sid, &zip_one, Some(&chosen), false, true).unwrap();
        let zf2 = zip::ZipArchive::new(fs::File::open(&zip_one).unwrap()).unwrap();
        assert!((0..zf2.len()).any(|i| zf2.name_for_index(i).unwrap().ends_with("media/Starfield_2026-12-04.png")));
    }

    fn base_test_cfg(game_root: &std::path::Path, docs_root: &std::path::Path, out_root: &std::path::Path) -> AppConfig {
        let mut cfg = AppConfig::default();
        cfg.paths.game_root = Some(game_root.to_path_buf());
        cfg.paths.docs_root = Some(docs_root.to_path_buf());
        cfg.paths.output_root = Some(out_root.to_path_buf());
        cfg.mod_manager.kind = ModManagerKind::Direct;
        cfg.watcher.settle_seconds = 0;
        cfg.watcher.max_wait_seconds = 0;
        cfg.media.auto_detect_dirs = false;
        cfg.export.auto_zip_on_exit = false;
        cfg
    }

    #[test]
    fn test_sfse_txt_and_loader_capture_and_summary_error_parsing() {
        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let out_root = tmp.path().join("Out");

        fs::create_dir_all(game_root.join("Data")).unwrap();
        fs::create_dir_all(docs_root.join("SFSE/Logs")).unwrap();

        fs::write(
            docs_root.join("SFSE/Logs/sfse.txt"),
            "SFSE runtime: initialize\n\
             plugin BadPlugin.dll (00000001) reported as incompatible during query\n\
             couldn't load plugin OldPlugin.dll (Error code 1114)\n",
        )
        .unwrap();
        fs::write(
            docs_root.join("SFSE/Logs/sfse_loader.txt"),
            "sfse loader 0.2.15\nlaunching Starfield.exe\n",
        )
        .unwrap();

        let cfg = base_test_cfg(&game_root, &docs_root, &out_root);
        let req = collector::CollectRequest {
            trigger_source: "unit_test".to_string(),
            session_start_utc: None, // exercise sfse_mtime fallback anchor!
            watched_process_states: Default::default(),
            force: true,
        };

        let outcome = collector::run_collection(&cfg, &req).unwrap();
        assert!(!outcome.skipped);
        let sdir = outcome.session_dir.unwrap();

        assert!(sdir.join("sfse_logs/sfse.txt").is_file());
        assert!(!sdir.join("sfse_logs/sfse.log").exists());
        assert!(sdir.join("sfse_logs/sfse_loader.txt").is_file());

        let summary = fs::read_to_string(sdir.join("SESSION_SUMMARY.md")).unwrap();
        assert!(summary.contains("- SFSE loader (sfse.txt): 2 plugin load errors"));
        assert!(summary.contains("reported as incompatible during query"));
        assert!(summary.contains("couldn't load plugin OldPlugin.dll"));

        // Ensure sfse.txt is not duplicated in MANIFEST.json
        let manifest: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(sdir.join("MANIFEST.json")).unwrap()).unwrap();
        let files = manifest["files"].as_array().unwrap();
        let sfse_entries = files
            .iter()
            .filter(|f| f["relative_path"].as_str() == Some("sfse_logs/sfse.txt"))
            .count();
        assert_eq!(sfse_entries, 1);
    }

    #[test]
    fn test_sfse_logs_widened_extensions_top_level_and_unsupported_manifest() {
        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let out_root = tmp.path().join("Out");

        fs::create_dir_all(game_root.join("Data")).unwrap();
        fs::create_dir_all(docs_root.join("SFSE/Logs/nested")).unwrap();

        // Main sfse.txt with 0 errors
        fs::write(docs_root.join("SFSE/Logs/sfse.txt"), "SFSE runtime: ok\n").unwrap();
        // Widened diagnostic extensions in SFSE/Logs (and nested)
        fs::write(docs_root.join("SFSE/Logs/diag.txt"), "text diag\n").unwrap();
        fs::write(docs_root.join("SFSE/Logs/state.json"), "{\"ok\":true}\n").unwrap();
        fs::write(docs_root.join("SFSE/Logs/events.jsonl"), "{\"ev\":1}\n").unwrap();
        fs::write(docs_root.join("SFSE/Logs/report.md"), "# Report\n").unwrap();
        fs::write(docs_root.join("SFSE/Logs/metrics.csv"), "a,b\n1,2\n").unwrap();
        fs::write(docs_root.join("SFSE/Logs/nested/sub.log"), "nested log\n").unwrap();
        // Same name in SFSE/Logs and top-level SFSE/: SFSE/Logs must win (no clobber)
        fs::write(docs_root.join("SFSE/Logs/shared.log"), "from_logs_dir\n").unwrap();
        fs::write(docs_root.join("SFSE/shared.log"), "from_parent_dir\n").unwrap();
        // Top-level SFSE/*.log unique file
        fs::write(docs_root.join("SFSE/HelperTool.log"), "helper output\n").unwrap();
        // Fresh non-text file in SFSE/Logs should be logged as unsupported_extension_fresh
        fs::write(docs_root.join("SFSE/Logs/trace.bin"), b"\x00\x01\x02\x03").unwrap();

        let cfg = base_test_cfg(&game_root, &docs_root, &out_root);
        let req = collector::CollectRequest {
            trigger_source: "unit_test".to_string(),
            session_start_utc: Some(Utc::now() - chrono::Duration::minutes(1)),
            watched_process_states: Default::default(),
            force: true,
        };

        let outcome = collector::run_collection(&cfg, &req).unwrap();
        let sdir = outcome.session_dir.unwrap();

        assert!(sdir.join("sfse_logs/diag.txt").is_file());
        assert!(sdir.join("sfse_logs/state.json").is_file());
        assert!(sdir.join("sfse_logs/events.jsonl").is_file());
        assert!(sdir.join("sfse_logs/report.md").is_file());
        assert!(sdir.join("sfse_logs/metrics.csv").is_file());
        assert!(sdir.join("sfse_logs/nested/sub.log").is_file());
        assert!(sdir.join("sfse_logs/HelperTool.log").is_file());
        assert!(!sdir.join("sfse_logs/trace.bin").exists());

        // SFSE/Logs/shared.log must not be clobbered by SFSE/shared.log
        assert_eq!(
            fs::read_to_string(sdir.join("sfse_logs/shared.log")).unwrap(),
            "from_logs_dir\n"
        );

        let summary = fs::read_to_string(sdir.join("SESSION_SUMMARY.md")).unwrap();
        assert!(summary.contains("- SFSE loader (sfse.txt): 0 plugin load errors"));

        let manifest: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(sdir.join("MANIFEST.json")).unwrap()).unwrap();
        let skipped = manifest["skipped_stale_files"].as_array().unwrap();
        assert!(skipped.iter().any(|e| {
            e["reason"].as_str() == Some("unsupported_extension_fresh")
                && e["path"].as_str().is_some_and(|p| p.ends_with("trace.bin"))
        }));
    }

    #[test]
    fn test_data_sfse_plugins_recursive_logs_without_colliding_with_sfse_logs() {
        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let out_root = tmp.path().join("Out");

        fs::create_dir_all(game_root.join("Data/SFSE/Plugins/NestedMod/logs")).unwrap();
        fs::create_dir_all(docs_root.join("SFSE/Logs")).unwrap();

        // Identical filename in My Games/SFSE/Logs and Data/SFSE/Plugins
        fs::write(docs_root.join("SFSE/Logs/PluginA.log"), "my_games_stub\n").unwrap();
        fs::write(game_root.join("Data/SFSE/Plugins/PluginA.log"), "data_plugins_full\n").unwrap();
        fs::write(game_root.join("Data/SFSE/Plugins/NestedMod/runtime.jsonl"), "{\"ok\":1}\n").unwrap();
        // Static .ini / .json directly in Data/SFSE/Plugins must be skipped
        fs::write(game_root.join("Data/SFSE/Plugins/PluginA.ini"), "[General]\nfoo=1\n").unwrap();
        fs::write(game_root.join("Data/SFSE/Plugins/PluginA.json"), "{\"cfg\":1}\n").unwrap();
        // .json inside a logs/ subfolder of Data/SFSE/Plugins is allowed
        fs::write(game_root.join("Data/SFSE/Plugins/NestedMod/logs/diag.json"), "{\"diag\":1}\n").unwrap();
        // Crash log in Data/SFSE/Plugins stays in crash_logs/, not sfse_data_logs/
        fs::write(game_root.join("Data/SFSE/Plugins/crash-test.log"), "EXCEPTION\n").unwrap();

        let cfg = base_test_cfg(&game_root, &docs_root, &out_root);
        let req = collector::CollectRequest {
            trigger_source: "unit_test".to_string(),
            session_start_utc: Some(Utc::now() - chrono::Duration::minutes(1)),
            watched_process_states: Default::default(),
            force: true,
        };

        let outcome = collector::run_collection(&cfg, &req).unwrap();
        let sdir = outcome.session_dir.unwrap();

        assert_eq!(fs::read_to_string(sdir.join("sfse_logs/PluginA.log")).unwrap(), "my_games_stub\n");
        assert_eq!(
            fs::read_to_string(sdir.join("sfse_data_logs/PluginA.log")).unwrap(),
            "data_plugins_full\n"
        );
        assert!(sdir.join("sfse_data_logs/NestedMod/runtime.jsonl").is_file());
        assert!(sdir.join("sfse_data_logs/NestedMod/logs/diag.json").is_file());
        assert!(!sdir.join("sfse_data_logs/PluginA.ini").exists());
        assert!(!sdir.join("sfse_data_logs/PluginA.json").exists());
        assert!(!sdir.join("sfse_data_logs/crash-test.log").exists());
        assert!(sdir.join("crash_logs/crash-test.log").is_file());
    }

    #[test]
    fn test_game_root_logs_and_generic_data_mod_logs() {
        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let out_root = tmp.path().join("Out");

        fs::create_dir_all(game_root.join("Data/ExampleBackend/Logs")).unwrap();
        fs::create_dir_all(game_root.join("SubDir")).unwrap();
        fs::create_dir_all(&docs_root).unwrap();

        // Top-level game-root .log (and a non-.log + nested .log that must not be swept)
        fs::write(game_root.join("ReShade.log"), "reshade init\n").unwrap();
        fs::write(game_root.join("readme.txt"), "not a log\n").unwrap();
        fs::write(game_root.join("SubDir/nested.log"), "not top-level\n").unwrap();

        // Generic Data/<ModDir>/Logs/*
        fs::write(game_root.join("Data/ExampleBackend/Logs/service.log"), "started\n").unwrap();
        fs::write(game_root.join("Data/ExampleBackend/Logs/trace.jsonl"), "{\"t\":1}\n").unwrap();
        fs::write(game_root.join("Data/ExampleBackend/Logs/ignored.bin"), b"\x00\x01").unwrap();

        let cfg = base_test_cfg(&game_root, &docs_root, &out_root);
        let req = collector::CollectRequest {
            trigger_source: "unit_test".to_string(),
            session_start_utc: Some(Utc::now() - chrono::Duration::minutes(1)),
            watched_process_states: Default::default(),
            force: true,
        };

        let outcome = collector::run_collection(&cfg, &req).unwrap();
        let sdir = outcome.session_dir.unwrap();

        assert!(sdir.join("game_root_logs/ReShade.log").is_file());
        assert!(!sdir.join("game_root_logs/readme.txt").exists());
        assert!(!sdir.join("game_root_logs/nested.log").exists());

        assert!(sdir.join("mod_logs/ExampleBackend/service.log").is_file());
        assert!(sdir.join("mod_logs/ExampleBackend/trace.jsonl").is_file());
        assert!(!sdir.join("mod_logs/ExampleBackend/ignored.bin").exists());
    }

    #[test]
    fn test_papyrus_user_logs_and_console_history() {
        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let out_root = tmp.path().join("Out");

        fs::create_dir_all(game_root.join("Data")).unwrap();
        fs::create_dir_all(docs_root.join("Logs/Script/User")).unwrap();

        fs::write(docs_root.join("Logs/Script/User/CustomMod.0.log"), "current session\n").unwrap();
        fs::write(docs_root.join("Logs/Script/User/CustomMod.1.log"), "rotated session\n").unwrap();
        fs::write(docs_root.join("Logs/Script/User/CustomMod.2.log"), "older session\n").unwrap();
        fs::write(docs_root.join("StarfieldConsoleHistory.log"), "help test 4\n").unwrap();

        let cfg = base_test_cfg(&game_root, &docs_root, &out_root);
        let req = collector::CollectRequest {
            trigger_source: "unit_test".to_string(),
            session_start_utc: Some(Utc::now() - chrono::Duration::minutes(1)),
            watched_process_states: Default::default(),
            force: true,
        };

        let outcome = collector::run_collection(&cfg, &req).unwrap();
        let sdir = outcome.session_dir.unwrap();

        assert!(sdir.join("papyrus_user_logs/CustomMod.0.log").is_file());
        assert!(!sdir.join("papyrus_user_logs/CustomMod.1.log").exists());
        assert!(!sdir.join("papyrus_user_logs/CustomMod.2.log").exists());
        assert_eq!(
            fs::read_to_string(sdir.join("misc_logs/StarfieldConsoleHistory.log")).unwrap(),
            "help test 4\n"
        );
    }

    fn write_with_mtime(path: &std::path::Path, contents: &str, mtime: chrono::DateTime<Utc>) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, contents).unwrap();
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(std::time::SystemTime::from(mtime)).unwrap();
    }

    #[test]
    fn test_manual_run_two_hour_session_uses_sfse_loader_anchor() {
        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let out_root = tmp.path().join("Out");

        fs::create_dir_all(game_root.join("Data/SFSE/Plugins")).unwrap();
        fs::create_dir_all(docs_root.join("SFSE/Logs")).unwrap();

        let now = Utc::now();
        let launch_time = now - chrono::Duration::hours(2);

        write_with_mtime(
            &docs_root.join("SFSE/Logs/sfse.txt"),
            "SFSE runtime: initialize\n",
            now,
        );
        write_with_mtime(
            &docs_root.join("SFSE/Logs/sfse_loader.txt"),
            "sfse loader 0.2.15\nlaunching Starfield.exe\n",
            launch_time,
        );
        write_with_mtime(
            &game_root.join("sfae.log"),
            "sfae initialized at launch\n",
            launch_time,
        );
        write_with_mtime(
            &game_root.join("Data/SFSE/Plugins/LaunchPlugin.log"),
            "plugin init at launch\n",
            launch_time,
        );
        write_with_mtime(
            &game_root.join("Data/SFSE/Plugins/StalePlugin.log"),
            "old session plugin log\n",
            now - chrono::Duration::hours(48),
        );

        let cfg = base_test_cfg(&game_root, &docs_root, &out_root);
        let req = collector::CollectRequest {
            trigger_source: "unit_test".to_string(),
            session_start_utc: None,
            watched_process_states: Default::default(),
            force: true,
        };

        let outcome = collector::run_collection(&cfg, &req).unwrap();
        assert!(!outcome.skipped);
        let sdir = outcome.session_dir.unwrap();

        assert!(sdir.join("game_root_logs/sfae.log").is_file());
        assert!(sdir.join("sfse_logs/sfse_loader.txt").is_file());
        assert!(sdir.join("sfse_data_logs/LaunchPlugin.log").is_file());
        assert!(!sdir.join("sfse_data_logs/StalePlugin.log").exists());
    }

    #[test]
    fn test_manual_run_missing_or_stale_sfse_loader_falls_back_to_10m() {
        let now = Utc::now();

        // Case 1: missing sfse_loader -> falls back to sfse_mtime - 10m
        {
            let tmp = tempdir().unwrap();
            let game_root = tmp.path().join("Game");
            let docs_root = tmp.path().join("Docs");
            let out_root = tmp.path().join("Out");

            fs::create_dir_all(game_root.join("Data/SFSE/Plugins")).unwrap();
            fs::create_dir_all(docs_root.join("SFSE/Logs")).unwrap();

            write_with_mtime(
                &docs_root.join("SFSE/Logs/sfse.txt"),
                "SFSE runtime: initialize\n",
                now,
            );
            write_with_mtime(
                &game_root.join("Data/SFSE/Plugins/RecentPlugin.log"),
                "recent log\n",
                now - chrono::Duration::minutes(5),
            );
            write_with_mtime(
                &game_root.join("Data/SFSE/Plugins/OlderPlugin.log"),
                "older than 10m\n",
                now - chrono::Duration::minutes(30),
            );

            let cfg = base_test_cfg(&game_root, &docs_root, &out_root);
            let req = collector::CollectRequest {
                trigger_source: "unit_test".to_string(),
                session_start_utc: None,
                watched_process_states: Default::default(),
                force: true,
            };

            let sdir = collector::run_collection(&cfg, &req).unwrap().session_dir.unwrap();
            assert!(sdir.join("sfse_data_logs/RecentPlugin.log").is_file());
            assert!(!sdir.join("sfse_data_logs/OlderPlugin.log").exists());
        }

        // Case 2: >24h-old sfse_loader -> falls back to sfse_mtime - 10m
        {
            let tmp = tempdir().unwrap();
            let game_root = tmp.path().join("Game");
            let docs_root = tmp.path().join("Docs");
            let out_root = tmp.path().join("Out");

            fs::create_dir_all(game_root.join("Data/SFSE/Plugins")).unwrap();
            fs::create_dir_all(docs_root.join("SFSE/Logs")).unwrap();

            write_with_mtime(
                &docs_root.join("SFSE/Logs/sfse.txt"),
                "SFSE runtime: initialize\n",
                now,
            );
            write_with_mtime(
                &docs_root.join("SFSE/Logs/sfse_loader.txt"),
                "sfse loader 0.2.15\n",
                now - chrono::Duration::hours(25),
            );
            write_with_mtime(
                &game_root.join("sfae.log"),
                "sfae 30m ago\n",
                now - chrono::Duration::minutes(30),
            );
            write_with_mtime(
                &game_root.join("Data/SFSE/Plugins/RecentPlugin.log"),
                "recent log\n",
                now - chrono::Duration::minutes(5),
            );

            let cfg = base_test_cfg(&game_root, &docs_root, &out_root);
            let req = collector::CollectRequest {
                trigger_source: "unit_test".to_string(),
                session_start_utc: None,
                watched_process_states: Default::default(),
                force: true,
            };

            let sdir = collector::run_collection(&cfg, &req).unwrap().session_dir.unwrap();
            assert!(!sdir.join("sfse_logs/sfse_loader.txt").exists());
            assert!(!sdir.join("game_root_logs/sfae.log").exists());
            assert!(sdir.join("sfse_data_logs/RecentPlugin.log").is_file());
        }
    }

    #[test]
    fn test_legacy_config_without_capture_full_papyrus_log_defaults_true() {
        let legacy_toml = r#"
schema_version = 1
first_run_completed = true

[paths]
extra_crash_dirs = []

[mod_manager]
kind = "auto"

[watcher]
poll_seconds = 5
show_collect_popup = true

[privacy]
scrub_usernames = false
extra_redact_terms = []

[export]
auto_zip_on_exit = false
zip_include_media_default = false
zip_scrub_usernames_default = true
"#;
        let parsed: AppConfig = toml::from_str(legacy_toml).unwrap();
        assert!(parsed.capture_full_papyrus_log);

        // Verify explicit false persists across save/load
        let tmp = tempdir().unwrap();
        let cfg_path = tmp.path().join("config.toml");
        let mut cfg = parsed;
        cfg.capture_full_papyrus_log = false;
        cfg.save(&cfg_path).unwrap();
        let reloaded = AppConfig::load_or_default(&cfg_path).unwrap();
        assert!(!reloaded.capture_full_papyrus_log);
    }

    #[test]
    fn test_full_papyrus_log_capture_redaction_zip_and_opt_out() {
        use std::io::Read;

        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let out_root_on = tmp.path().join("OutOn");
        let out_root_off = tmp.path().join("OutOff");

        fs::create_dir_all(game_root.join("Data")).unwrap();
        fs::create_dir_all(docs_root.join("Logs/Script")).unwrap();
        fs::write(
            docs_root.join("StarfieldCustom.ini"),
            "[Papyrus]\nbEnableLogging=1\n",
        )
        .unwrap();

        // Construct a >300 KB Papyrus.0.log with early sentinel, secret token, user path, and tail sentinel
        let mut papyrus_body = String::with_capacity(360_000);
        papyrus_body.push_str(
            "[12/12/2026 - 04:00:00PM] PAPYRUS_HEAD_SENTINEL api_key = sk-1234567890abcdefghij1234\n",
        );
        papyrus_body.push_str(
            "[12/12/2026 - 04:00:01PM] Path: C:\\Users\\StarbornAlice\\Documents\\My Games\\Starfield\\Data\n",
        );
        papyrus_body.push_str(
            "[12/12/2026 - 04:00:02PM] error: Sample error in TestQuest.psc\n",
        );
        for i in 0..3_200_u32 {
            papyrus_body.push_str(&format!(
                "[12/12/2026 - 04:05:{:02}PM] Info: Telemetry line {:05} padding_payload_for_300kb_full_capture_check_0123456789\n",
                i % 60,
                i
            ));
        }
        papyrus_body.push_str("[12/12/2026 - 04:59:59PM] PAPYRUS_TAIL_SENTINEL\n");
        assert!(papyrus_body.len() > 300_000);

        fs::write(docs_root.join("Logs/Script/Papyrus.0.log"), &papyrus_body).unwrap();

        // Case 1: capture_full_papyrus_log = true (default)
        let cfg_on = base_test_cfg(&game_root, &docs_root, &out_root_on);
        assert!(cfg_on.capture_full_papyrus_log);
        let req = collector::CollectRequest {
            trigger_source: "unit_test".to_string(),
            session_start_utc: Some(Utc::now() - chrono::Duration::minutes(1)),
            watched_process_states: Default::default(),
            force: true,
        };
        let outcome_on = collector::run_collection(&cfg_on, &req).unwrap();
        let sdir_on = outcome_on.session_dir.unwrap();
        let sid_on = outcome_on.session_id.unwrap();

        assert!(sdir_on.join("papyrus_digest.md").is_file());
        let raw_copy_path = sdir_on.join("logs/Papyrus.0.log");
        assert!(raw_copy_path.is_file());

        let copied = fs::read_to_string(&raw_copy_path).unwrap();
        assert!(copied.len() > 300_000, "expected full >300 KB Papyrus copy, got {} bytes", copied.len());
        assert!(copied.contains("PAPYRUS_HEAD_SENTINEL"));
        assert!(copied.contains("PAPYRUS_TAIL_SENTINEL"));
        assert!(!copied.contains("[TRUNCATED:"));
        assert!(copied.contains("<REDACTED>"));
        assert!(!copied.contains("sk-1234567890abcdefghij1234"));

        let manifest_on: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(sdir_on.join("MANIFEST.json")).unwrap()).unwrap();
        assert_eq!(manifest_on["papyrus_full_log_captured"].as_bool(), Some(true));
        assert!(manifest_on["truncation_notes"].as_array().unwrap().is_empty());
        assert!(manifest_on["files"].as_array().unwrap().iter().any(|f| {
            f["relative_path"].as_str() == Some("logs/Papyrus.0.log")
                && f["redacted"].as_bool() == Some(true)
        }));

        // Verify .zip export includes logs/Papyrus.0.log with username scrubbing applied
        let zip_path = out_root_on.join("exports").join("papyrus_check.zip");
        bundle::create_shareable_zip(&out_root_on, &sid_on, &zip_path, false, true).unwrap();
        let mut archive = zip::ZipArchive::new(fs::File::open(&zip_path).unwrap()).unwrap();
        let entry_name = format!("{}/logs/Papyrus.0.log", sid_on);
        let mut zipped_log = String::new();
        archive.by_name(&entry_name).unwrap().read_to_string(&mut zipped_log).unwrap();
        assert!(zipped_log.len() > 300_000);
        assert!(zipped_log.contains("PAPYRUS_HEAD_SENTINEL"));
        assert!(zipped_log.contains("PAPYRUS_TAIL_SENTINEL"));
        assert!(!zipped_log.contains("sk-1234567890abcdefghij1234"));
        assert!(zipped_log.contains("C:\\Users\\<USER>\\Documents"));
        assert!(!zipped_log.contains("StarbornAlice"));

        // Case 2: capture_full_papyrus_log = false omits logs/Papyrus.0.log while keeping digest
        let mut cfg_off = base_test_cfg(&game_root, &docs_root, &out_root_off);
        cfg_off.capture_full_papyrus_log = false;
        let outcome_off = collector::run_collection(&cfg_off, &req).unwrap();
        let sdir_off = outcome_off.session_dir.unwrap();

        assert!(sdir_off.join("papyrus_digest.md").is_file());
        assert!(!sdir_off.join("logs/Papyrus.0.log").exists());
        let manifest_off: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(sdir_off.join("MANIFEST.json")).unwrap()).unwrap();
        assert_eq!(manifest_off["papyrus_full_log_captured"].as_bool(), Some(false));
    }

    #[test]
    fn test_runtime_inspector_jsonl_intact_capture_redaction_and_zip() {
        use std::io::Read;

        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let out_root = tmp.path().join("Out");

        fs::create_dir_all(game_root.join("Data")).unwrap();
        fs::create_dir_all(docs_root.join("SFSE/Logs")).unwrap();

        let now = Utc::now();
        let line_count: usize = 2_400;
        let mut jsonl_body = String::with_capacity(380_000);
        for i in 0..line_count {
            let line = match i {
                0 => "{\"seq\":0,\"tag\":\"JSONL_HEAD_SENTINEL\",\"token\":\"sk-9876543210zyxwvutsrq9876\",\"path\":\"C:\\\\Users\\\\StarbornAlice\\\\Documents\\\\Starfield\"}\n".to_string(),
                1 => "{\"seq\":1,\"alt_path\":\"C:/Users/StarbornAlice\",\"ok\":true}\n".to_string(),
                n if n == line_count - 1 => format!(
                    "{{\"seq\":{},\"tag\":\"JSONL_TAIL_SENTINEL\",\"form\":\"0x00012345\",\"detail\":\"final_record_intact\"}}\n",
                    n
                ),
                n => format!(
                    "{{\"seq\":{},\"event\":\"actor_value_sample\",\"form\":\"0x{:08X}\",\"payload\":\"runtime_inspector_structured_telemetry_record_0123456789abcdef\"}}\n",
                    n, n
                ),
            };
            jsonl_body.push_str(&line);
        }
        assert!(jsonl_body.len() > 300_000);

        let fresh_name = "RuntimeInspector_20261212_163000.jsonl";
        let stale_name = "RuntimeInspector_20261201_000000.jsonl";
        write_with_mtime(&docs_root.join("SFSE/Logs").join(fresh_name), &jsonl_body, now);
        write_with_mtime(
            &docs_root.join("SFSE/Logs").join(stale_name),
            "{\"seq\":0,\"stale\":true}\n",
            now - chrono::Duration::hours(48),
        );

        let cfg = base_test_cfg(&game_root, &docs_root, &out_root);
        let req = collector::CollectRequest {
            trigger_source: "unit_test".to_string(),
            session_start_utc: Some(now - chrono::Duration::minutes(1)),
            watched_process_states: Default::default(),
            force: true,
        };

        let outcome = collector::run_collection(&cfg, &req).unwrap();
        let sdir = outcome.session_dir.unwrap();
        let sid = outcome.session_id.unwrap();

        let captured_path = sdir.join("sfse_logs").join(fresh_name);
        assert!(captured_path.is_file());
        assert!(!sdir.join("sfse_logs").join(stale_name).exists());

        let captured = fs::read_to_string(&captured_path).unwrap();
        assert!(captured.len() > 300_000, "expected intact >300 KB JSONL, got {} bytes", captured.len());
        assert!(!captured.contains("[TRUNCATED:"));
        assert!(captured.contains("JSONL_HEAD_SENTINEL"));
        assert!(captured.contains("JSONL_TAIL_SENTINEL"));
        assert!(captured.contains("<REDACTED>"));
        assert!(!captured.contains("sk-9876543210zyxwvutsrq9876"));

        let captured_lines: Vec<&str> = captured.lines().collect();
        assert_eq!(captured_lines.len(), line_count);
        for (idx, line) in captured_lines.iter().enumerate() {
            let parsed: serde_json::Value = serde_json::from_str(line)
                .unwrap_or_else(|e| panic!("Invalid JSON on captured line {idx}: {e}"));
            assert_eq!(parsed["seq"].as_u64(), Some(idx as u64));
        }

        // Verify .zip export includes intact JSONL and keeps every JSON line valid after username scrubbing
        let zip_path = out_root.join("exports").join("jsonl_check.zip");
        bundle::create_shareable_zip(&out_root, &sid, &zip_path, false, true).unwrap();
        let mut archive = zip::ZipArchive::new(fs::File::open(&zip_path).unwrap()).unwrap();
        let entry_name = format!("{}/sfse_logs/{}", sid, fresh_name);
        let mut zipped_jsonl = String::new();
        archive.by_name(&entry_name).unwrap().read_to_string(&mut zipped_jsonl).unwrap();

        assert!(zipped_jsonl.len() > 300_000);
        assert!(!zipped_jsonl.contains("StarbornAlice"));
        assert!(!zipped_jsonl.contains("sk-9876543210zyxwvutsrq9876"));
        let zipped_lines: Vec<&str> = zipped_jsonl.lines().collect();
        assert_eq!(zipped_lines.len(), line_count);
        for (idx, line) in zipped_lines.iter().enumerate() {
            let parsed: serde_json::Value = serde_json::from_str(line)
                .unwrap_or_else(|e| panic!("Invalid JSON on zipped line {idx}: {e}"));
            assert_eq!(parsed["seq"].as_u64(), Some(idx as u64));
        }
        let first_obj: serde_json::Value = serde_json::from_str(zipped_lines[0]).unwrap();
        assert_eq!(first_obj["token"].as_str(), Some("<REDACTED>"));
        assert_eq!(first_obj["path"].as_str(), Some("C:\\Users\\<USER>\\Documents\\Starfield"));
        let second_obj: serde_json::Value = serde_json::from_str(zipped_lines[1]).unwrap();
        assert_eq!(second_obj["alt_path"].as_str(), Some("C:/Users/<USER>"));
    }

    #[test]
    fn test_line_aligned_tail_never_slices_jsonl_or_crlf_lines() {
        let tmp = tempdir().unwrap();
        let p = tmp.path().join("telemetry.jsonl");
        let mut body = String::new();
        for i in 0..40_u32 {
            body.push_str(&format!("{{\"seq\":{},\"msg\":\"record_{:02}\"}}\r\n", i, i));
        }
        fs::write(&p, &body).unwrap();

        // Cap below total length to force line-aligned tail truncation
        let cap: u64 = 200;
        let tail = collector::read_line_aligned_tail_utf8(&p, cap).unwrap();
        assert!(tail.truncated);
        assert_eq!(tail.original_bytes, body.len() as u64);
        assert!(tail.kept_bytes > 0 && tail.kept_bytes <= cap);
        assert!(!tail.text.starts_with('\r') && !tail.text.starts_with('\n'));

        let lines: Vec<&str> = tail.text.lines().collect();
        assert!(!lines.is_empty());
        let last: serde_json::Value = serde_json::from_str(lines.last().unwrap()).unwrap();
        assert_eq!(last["seq"].as_u64(), Some(39));
        for (idx, line) in lines.iter().enumerate() {
            serde_json::from_str::<serde_json::Value>(line)
                .unwrap_or_else(|e| panic!("Truncated JSONL line {idx} is invalid JSON: {e} ({line})"));
        }

        // Exact newline boundary check: 3 lines of 10 bytes each ("012345678\n")
        let p_exact = tmp.path().join("exact.log");
        fs::write(&p_exact, "012345678\n112345678\n212345678\n").unwrap();
        let exact_tail = collector::read_line_aligned_tail_utf8(&p_exact, 20).unwrap();
        assert!(exact_tail.truncated);
        assert_eq!(exact_tail.text, "112345678\n212345678\n");
        assert_eq!(exact_tail.kept_bytes, 20);
    }

    fn build_direct_layout(game_root: &std::path::Path, docs_root: &std::path::Path) -> mod_organizer::ResolvedModLayout {
        let mut cfg = AppConfig::default();
        cfg.paths.game_root = Some(game_root.to_path_buf());
        cfg.paths.docs_root = Some(docs_root.to_path_buf());
        cfg.mod_manager.kind = ModManagerKind::Direct;
        let env = discovery::discover_environment(&cfg);
        mod_organizer::resolve_mod_layout(&cfg, &env)
    }

    #[test]
    fn engine_fixes_custom_ini_overrides_base_case_insensitively() {
        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let plugins_dir = game_root.join("Data/SFSE/Plugins");
        fs::create_dir_all(&plugins_dir).unwrap();
        fs::create_dir_all(&docs_root).unwrap();

        fs::write(
            plugins_dir.join("StarfieldEngineFixes.ini"),
            "[Settings]\nbEngineLoadOptimizer=0\nbIncreaseFileHandleLimit=0\nbBaseOnlyFlag=1\n",
        )
        .unwrap();
        fs::write(
            plugins_dir.join("StarfieldEngineFixesCustom.ini"),
            "[settings]\nbengineloadoptimizer=1\nbIncreaseFileHandleLimit=1\nbCustomAdded=1\n",
        )
        .unwrap();

        let layout = build_direct_layout(&game_root, &docs_root);
        let built = env_snapshot::build_environment_snapshot(
            Some(&game_root),
            &layout,
            &PrivacyConfig::default(),
        );

        let merged = built
            .snapshot
            .ini_engine_fixes
            .as_ref()
            .expect("ini_engine_fixes should be populated");
        assert_eq!(merged.len(), 1, "case-insensitive section merge must not duplicate [Settings]");
        let settings = merged.get("Settings").expect("canonical [Settings] section");
        assert_eq!(settings.get("bEngineLoadOptimizer").map(String::as_str), Some("1"));
        assert_eq!(settings.get("bIncreaseFileHandleLimit").map(String::as_str), Some("1"));
        assert_eq!(settings.get("bBaseOnlyFlag").map(String::as_str), Some("1"));
        assert_eq!(settings.get("bCustomAdded").map(String::as_str), Some("1"));
        assert!(!settings.contains_key("bengineloadoptimizer"));

        assert_eq!(
            built.snapshot.ini_engine_fixes_sources,
            vec![
                "StarfieldEngineFixes.ini".to_string(),
                "StarfieldEngineFixesCustom.ini".to_string()
            ]
        );

        let ov = built
            .snapshot
            .ini_engine_fixes_overrides
            .get("Settings")
            .expect("override [Settings] section");
        assert_eq!(ov.len(), 3);
        assert_eq!(ov.get("bEngineLoadOptimizer").map(String::as_str), Some("1"));
        assert_eq!(ov.get("bIncreaseFileHandleLimit").map(String::as_str), Some("1"));
        assert_eq!(ov.get("bCustomAdded").map(String::as_str), Some("1"));
        assert!(!ov.contains_key("bBaseOnlyFlag"));
        assert!(built.snapshot.sfse_custom_overrides.is_empty());
    }

    #[test]
    fn engine_fixes_ignores_timestamped_custom_backups() {
        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let plugins_dir = game_root.join("Data/SFSE/Plugins");
        fs::create_dir_all(&plugins_dir).unwrap();
        fs::create_dir_all(&docs_root).unwrap();

        fs::write(
            plugins_dir.join("StarfieldEngineFixes.ini"),
            "[Settings]\nbEngineLoadOptimizer=0\n",
        )
        .unwrap();
        fs::write(
            plugins_dir.join("StarfieldEngineFixesCustom_261120212603.ini"),
            "[Settings]\nbEngineLoadOptimizer=1\n",
        )
        .unwrap();
        fs::write(
            plugins_dir.join("StarfieldEngineFixesCustom.ini.bak"),
            "[Settings]\nbEngineLoadOptimizer=1\n",
        )
        .unwrap();
        fs::write(
            plugins_dir.join("ExamplePluginCustom_20261213.ini"),
            "[General]\nEnabled=1\n",
        )
        .unwrap();
        fs::write(
            plugins_dir.join("OtherCustom.ini.baked"),
            "[General]\nEnabled=1\n",
        )
        .unwrap();

        let layout = build_direct_layout(&game_root, &docs_root);
        let built = env_snapshot::build_environment_snapshot(
            Some(&game_root),
            &layout,
            &PrivacyConfig::default(),
        );

        let settings = built
            .snapshot
            .ini_engine_fixes
            .as_ref()
            .and_then(|m| m.get("Settings"))
            .expect("base Settings section");
        assert_eq!(settings.get("bEngineLoadOptimizer").map(String::as_str), Some("0"));
        assert_eq!(
            built.snapshot.ini_engine_fixes_sources,
            vec!["StarfieldEngineFixes.ini".to_string()]
        );
        assert!(built.snapshot.ini_engine_fixes_overrides.is_empty());
        assert!(built.snapshot.sfse_custom_overrides.is_empty());
    }

    #[test]
    fn sfse_custom_overrides_captures_generic_plugin_custom_ini_and_toml() {
        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let plugins_dir = game_root.join("Data/SFSE/Plugins");
        fs::create_dir_all(&plugins_dir).unwrap();
        fs::create_dir_all(&docs_root).unwrap();

        fs::write(
            plugins_dir.join("StarfieldEngineFixes.ini"),
            "[Settings]\nbEngineLoadOptimizer=0\n",
        )
        .unwrap();
        fs::write(
            plugins_dir.join("StarfieldEngineFixesCustom.ini"),
            "[Settings]\nbEngineLoadOptimizer=1\n",
        )
        .unwrap();
        fs::write(
            plugins_dir.join("ExamplePluginCustom.ini"),
            "; comment\n[General]\nbEnabled = 1\nsExportDir = C:\\Users\\SampleUser\\Documents\\Export\n",
        )
        .unwrap();
        fs::write(
            plugins_dir.join("Another_custom.toml"),
            "# comment\nroot_flag = true\n[tuning]\nmax_threads = 8\n",
        )
        .unwrap();

        let layout = build_direct_layout(&game_root, &docs_root);
        let privacy = PrivacyConfig {
            scrub_usernames: true,
            extra_redact_terms: vec![],
        };
        let built = env_snapshot::build_environment_snapshot(Some(&game_root), &layout, &privacy);

        assert!(
            !built
                .snapshot
                .sfse_custom_overrides
                .contains_key("StarfieldEngineFixesCustom.ini"),
            "StarfieldEngineFixesCustom.ini must not be duplicated in sfse_custom_overrides"
        );
        let ini_ov = built
            .snapshot
            .sfse_custom_overrides
            .get("ExamplePluginCustom.ini")
            .expect("ExamplePluginCustom.ini captured");
        assert_eq!(
            ini_ov
                .get("General")
                .and_then(|s| s.get("bEnabled"))
                .map(String::as_str),
            Some("1")
        );
        assert_eq!(
            ini_ov
                .get("General")
                .and_then(|s| s.get("sExportDir"))
                .map(String::as_str),
            Some("C:\\Users\\<USER>\\Documents\\Export")
        );

        let toml_ov = built
            .snapshot
            .sfse_custom_overrides
            .get("Another_custom.toml")
            .expect("Another_custom.toml captured");
        assert_eq!(
            toml_ov
                .get("root")
                .and_then(|s| s.get("root_flag"))
                .map(String::as_str),
            Some("true")
        );
        assert_eq!(
            toml_ov
                .get("tuning")
                .and_then(|s| s.get("max_threads"))
                .map(String::as_str),
            Some("8")
        );
        assert!(built.redacted_ini);
    }

    #[test]
    fn env_hash_changes_when_custom_override_changes() {
        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let plugins_dir = game_root.join("Data/SFSE/Plugins");
        fs::create_dir_all(&plugins_dir).unwrap();
        fs::create_dir_all(&docs_root).unwrap();

        fs::write(
            plugins_dir.join("StarfieldEngineFixes.ini"),
            "[Settings]\nbEngineLoadOptimizer=0\n",
        )
        .unwrap();
        fs::write(
            plugins_dir.join("StarfieldEngineFixesCustom.ini"),
            "[Settings]\nbEngineLoadOptimizer=0\n",
        )
        .unwrap();

        let layout = build_direct_layout(&game_root, &docs_root);
        let before = env_snapshot::build_environment_snapshot(
            Some(&game_root),
            &layout,
            &PrivacyConfig::default(),
        );

        fs::write(
            plugins_dir.join("StarfieldEngineFixesCustom.ini"),
            "[Settings]\nbEngineLoadOptimizer=1\n",
        )
        .unwrap();

        let after = env_snapshot::build_environment_snapshot(
            Some(&game_root),
            &layout,
            &PrivacyConfig::default(),
        );
        assert_ne!(before.fingerprint, after.fingerprint);
    }

    #[test]
    fn base_game_ini_mo2_priority_and_backup_isolation() {
        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let mo2_root = tmp.path().join("MO2");
        let prof_dir = mo2_root.join("profiles/Default");
        fs::create_dir_all(game_root.join("Data")).unwrap();
        fs::create_dir_all(&docs_root).unwrap();
        fs::create_dir_all(&prof_dir).unwrap();

        fs::write(
            mo2_root.join("ModOrganizer.ini"),
            "[General]\nselected_profile=@ByteArray(Default)\n",
        )
        .unwrap();
        // Shipped Starfield.ini in game root is intentionally not merged into ini_custom_relevant
        fs::write(
            game_root.join("Starfield.ini"),
            "[General]\nsStartingConsoleCommand=bat game_default\n",
        )
        .unwrap();
        // Global My Games INIs + backup siblings that must never shadow them
        fs::write(
            docs_root.join("StarfieldCustom.ini"),
            "[Archive]\nbInvalidateOlderFiles=0\n",
        )
        .unwrap();
        fs::write(
            docs_root.join("StarfieldCustom.ini.baked"),
            "[Archive]\nbInvalidateOlderFiles=9\n",
        )
        .unwrap();
        fs::write(
            docs_root.join("StarfieldPrefs.ini"),
            "[SaveGame]\nbAllowScriptedAutosave=1\n",
        )
        .unwrap();
        fs::write(
            docs_root.join("StarfieldPrefs.ini.bak"),
            "[SaveGame]\nbAllowScriptedAutosave=0\n",
        )
        .unwrap();
        // Profile-local StarfieldCustom.ini overrides My Games; StarfieldPrefs.ini falls back to My Games
        fs::write(
            prof_dir.join("StarfieldCustom.ini"),
            "[Archive]\nbInvalidateOlderFiles=1\n",
        )
        .unwrap();

        let mut cfg = AppConfig::default();
        cfg.paths.game_root = Some(game_root.clone());
        cfg.paths.docs_root = Some(docs_root.clone());
        cfg.mod_manager.kind = ModManagerKind::Mo2;
        cfg.mod_manager.mo2_instance_dir = Some(mo2_root);

        let env = discovery::discover_environment(&cfg);
        let layout = mod_organizer::resolve_mod_layout(&cfg, &env);
        let built = env_snapshot::build_environment_snapshot(
            Some(&game_root),
            &layout,
            &PrivacyConfig::default(),
        );

        let custom = built
            .snapshot
            .ini_custom_relevant
            .as_ref()
            .expect("ini_custom_relevant");
        assert_eq!(
            custom
                .get("Archive")
                .and_then(|s| s.get("bInvalidateOlderFiles"))
                .map(String::as_str),
            Some("1")
        );
        assert!(
            custom
                .get("General")
                .and_then(|s| s.get("sStartingConsoleCommand"))
                .is_none(),
            "Starfield.ini should not be merged into ini_custom_relevant"
        );

        let prefs = built
            .snapshot
            .ini_prefs_relevant
            .as_ref()
            .expect("ini_prefs_relevant");
        assert_eq!(
            prefs
                .get("SaveGame")
                .and_then(|s| s.get("bAllowScriptedAutosave"))
                .map(String::as_str),
            Some("1")
        );
    }

    #[test]
    fn vortex_multi_manifest_auto_discovery_merge_and_provenance() {
        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let data_dir = game_root.join("Data");
        fs::create_dir_all(data_dir.join("SFSE/Plugins")).unwrap();
        fs::create_dir_all(data_dir.join("Scripts")).unwrap();
        fs::create_dir_all(&docs_root).unwrap();

        fs::write(game_root.join("sfse_loader.exe"), b"MZ").unwrap();
        fs::write(game_root.join("sfse_1_16_244.dll"), b"MZ").unwrap();
        fs::write(data_dir.join("SampleMod.esm"), b"TES4").unwrap();
        fs::write(data_dir.join("SampleMod - Main.ba2"), b"BTDX").unwrap();
        fs::write(data_dir.join("SFSE/Plugins/TestPlugin.dll"), b"MZ").unwrap();
        fs::write(
            data_dir.join("SFSE/Plugins/TestPlugin.ini"),
            "[Settings]\nbEnabled = 1\n",
        )
        .unwrap();
        fs::write(
            data_dir.join("SFSE/Plugins/versionlib-1-16-244-0.bin"),
            b"ADDRLIB",
        )
        .unwrap();
        fs::write(data_dir.join("Scripts/TestQuest.pex"), b"PEX").unwrap();

        let root_manifest = serde_json::json!({
            "version": 1,
            "deploymentMethod": "hardlink_activator",
            "targetPath": game_root.to_string_lossy(),
            "files": [
                { "relPath": "sfse_loader.exe", "source": "SFSE 0.2.21" },
                { "relPath": "sfse_1_16_244.dll", "source": "SFSE 0.2.21" }
            ]
        });
        fs::write(
            game_root.join("vortex.deployment.json"),
            serde_json::to_string_pretty(&root_manifest).unwrap(),
        )
        .unwrap();

        let data_manifest = serde_json::json!({
            "version": 1,
            "deploymentMethod": "hardlink_activator",
            "targetPath": data_dir.to_string_lossy(),
            "files": [
                { "relPath": "SampleMod.esm", "source": "SampleMod v1.0" },
                { "relPath": "SampleMod - Main.ba2", "source": "SampleMod v1.0" },
                { "relPath": "Scripts\\TestQuest.pex", "source": "SampleMod v1.0" },
                { "relPath": "SFSE\\Plugins\\TestPlugin.dll", "source": "TestPlugin v2.0" },
                { "relPath": "SFSE\\Plugins\\TestPlugin.ini", "source": "TestPlugin v2.0" },
                { "relPath": "SFSE\\Plugins\\versionlib-1-16-244-0.bin", "source": "Address Library" }
            ]
        });
        fs::write(
            data_dir.join("vortex.deployment.starfield-data-folder.json"),
            serde_json::to_string_pretty(&data_manifest).unwrap(),
        )
        .unwrap();

        let mut cfg = AppConfig::default();
        cfg.paths.game_root = Some(game_root.clone());
        cfg.paths.docs_root = Some(docs_root.clone());
        cfg.mod_manager.kind = ModManagerKind::Auto;
        // Isolate from any local MO2 install on the host running tests
        cfg.mod_manager.mo2_instance_dir = Some(tmp.path().join("NonExistentMO2"));

        let env = discovery::discover_environment(&cfg);
        assert_eq!(env.detected_mod_manager, ModManagerKind::Vortex);
        assert_eq!(env.vortex_manifests.len(), 2);
        assert_eq!(env.vortex_manifests[0].scope, "game_root");
        assert_eq!(env.vortex_manifests[1].scope, "data");

        let layout = mod_organizer::resolve_mod_layout(&cfg, &env);
        assert_eq!(layout.mod_manager, ModManagerKind::Vortex);
        assert_eq!(layout.vortex_manifests.len(), 2);
        assert_eq!(
            layout.vortex_deployment_methods,
            vec!["hardlink_activator".to_string()]
        );
        assert_eq!(layout.vortex_total_deployed_files, 8);
        assert_eq!(
            layout.managed_mod_names,
            vec![
                "Address Library".to_string(),
                "SFSE 0.2.21".to_string(),
                "SampleMod v1.0".to_string(),
                "TestPlugin v2.0".to_string(),
            ]
        );

        let built = env_snapshot::build_environment_snapshot(
            Some(&game_root),
            &layout,
            &PrivacyConfig::default(),
        );
        let snap = &built.snapshot;
        assert_eq!(snap.mod_manager, ModManagerKind::Vortex);
        assert_eq!(snap.vortex_manifests.len(), 2);
        assert_eq!(snap.vortex_total_deployed_files, 8);
        assert_eq!(
            snap.data_plugin_files[0].vortex_mod.as_deref(),
            Some("SampleMod v1.0")
        );
        assert_eq!(
            snap.ba2_archives[0].vortex_mod.as_deref(),
            Some("SampleMod v1.0")
        );
        assert_eq!(
            snap.sfse_dll_plugins[0].vortex_mod.as_deref(),
            Some("TestPlugin v2.0")
        );
        assert_eq!(
            snap.sfse_plugin_configs[0].vortex_mod.as_deref(),
            Some("TestPlugin v2.0")
        );
        assert_eq!(
            snap.address_library_files[0].vortex_mod.as_deref(),
            Some("Address Library")
        );
        assert_eq!(
            snap.loose_tracked_files[0].vortex_mod.as_deref(),
            Some("SampleMod v1.0")
        );
        assert_eq!(snap.game_root_dlls.len(), 2);
        assert!(snap
            .game_root_dlls
            .iter()
            .all(|d| d.vortex_mod.as_deref() == Some("SFSE 0.2.21")));

        // Verify diff reports added/removed Vortex mods and manifest changes
        let mut next_snap = snap.clone();
        next_snap.managed_mod_names.push("NewVortexMod".to_string());
        next_snap.managed_mod_names.retain(|m| m != "Address Library");
        next_snap.vortex_manifests[1].mod_count = 4;
        let diff = env_snapshot::compare_env_snapshots(snap, &next_snap);
        assert_eq!(
            diff.managed_mods_changed,
            vec![
                "ADDED: NewVortexMod".to_string(),
                "REMOVED: Address Library".to_string(),
            ]
        );
        assert_eq!(
            diff.vortex_manifests_changed,
            vec!["MODIFIED: data/vortex.deployment.starfield-data-folder.json".to_string()]
        );
    }

    #[test]
    fn my_games_data_junction_deduplication_preserves_game_data_and_1x_counts() {
        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let out_root = tmp.path().join("Out");
        let game_data = game_root.join("Data");
        let docs_data = docs_root.join("Data");

        fs::create_dir_all(game_data.join("Scripts")).unwrap();
        fs::create_dir_all(game_data.join("Sound")).unwrap();
        fs::create_dir_all(game_data.join("Textures")).unwrap();
        fs::create_dir_all(game_data.join("Video")).unwrap();
        fs::create_dir_all(&docs_root).unwrap();

        fs::write(game_data.join("TestMod.esm"), b"TES4").unwrap();
        fs::write(game_data.join("Scripts/Main.pex"), b"PEX").unwrap();
        fs::write(game_data.join("Sound/shot.wav"), b"RIFF1234").unwrap();
        fs::write(game_data.join("Textures/tex.dds"), b"DDS ").unwrap();
        fs::write(game_data.join("Video/intro.bk2"), b"BIK2").unwrap();

        #[cfg(windows)]
        {
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&docs_data)
                .arg(&game_data)
                .status()
                .expect("mklink /J");
            assert!(status.success(), "mklink /J failed");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&game_data, &docs_data).unwrap();
        }

        let cfg = base_test_cfg(&game_root, &docs_root, &out_root);
        let env = discovery::discover_environment(&cfg);
        let layout = mod_organizer::resolve_mod_layout(&cfg, &env);
        assert!(layout.my_games_data_is_junction_to_game_data);
        assert_eq!(layout.data_layers.len(), 1);
        assert_eq!(layout.data_layers[0].tag, "GameData");

        let built = env_snapshot::build_environment_snapshot(
            Some(&game_root),
            &layout,
            &PrivacyConfig::default(),
        );
        let snap = &built.snapshot;
        assert!(snap.my_games_data_is_junction_to_game_data);
        assert_eq!(snap.data_plugin_files.len(), 1);
        assert_eq!(snap.data_plugin_files[0].source, "GameData");
        assert_eq!(snap.loose_tracked_files.len(), 1);
        assert_eq!(snap.loose_tracked_files[0].source, "GameData");
        assert_eq!(snap.loose_summary_only_counts["Sound"].file_count, 1);
        assert_eq!(snap.loose_summary_only_counts["Textures"].file_count, 1);
        assert_eq!(snap.loose_summary_only_counts["Video"].file_count, 1);

        let req = collector::CollectRequest {
            trigger_source: "unit_test".to_string(),
            session_start_utc: Some(Utc::now() - chrono::Duration::minutes(1)),
            watched_process_states: Default::default(),
            force: true,
        };
        let outcome = collector::run_collection(&cfg, &req).unwrap();
        let sdir = outcome.session_dir.unwrap();
        let env_md = fs::read_to_string(sdir.join("ENVIRONMENT.md")).unwrap();
        assert!(env_md.contains("My Games\\Data: NTFS junction -> GameData (deduplicated)"));

        #[cfg(windows)]
        let _ = fs::remove_dir(&docs_data);
        #[cfg(unix)]
        let _ = fs::remove_file(&docs_data);
    }

    #[test]
    fn env_parity_signals_ba2_root_dlls_addrlib_inis_recursive_sfse_tracked_dirs_and_settings_diff() {
        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let data_dir = game_root.join("Data");

        fs::create_dir_all(data_dir.join("SFSE/Plugins/OSF/Settings/schemas")).unwrap();
        fs::create_dir_all(data_dir.join("SFSE/Plugins/AISS")).unwrap();
        fs::create_dir_all(data_dir.join("SFSE/Plugins/TooDeep/a/b/c")).unwrap();
        for dir in ["Geometries", "Materials", "Vis", "Seq", "LODSettings"] {
            fs::create_dir_all(data_dir.join(dir)).unwrap();
        }
        fs::create_dir_all(&docs_root).unwrap();

        // GameRoot binaries (tracked vs unrelated)
        for bin in [
            "sfse_loader.exe",
            "sfse_1_16_244.dll",
            "winhttp.dll",
            "nvngx_dlss.dll",
            "sl.interposer.dll",
            "libxess.dll",
            "CKPE.Starfield.dll",
            "Qt5Core.dll",
        ] {
            fs::write(game_root.join(bin), b"MZ").unwrap();
        }

        // Base INIs with secret + user path for redaction check
        fs::write(
            game_root.join("Starfield.ini"),
            "[General]\nsLanguage=en\napi_key=sk-1234567890abcdefghij1234\n",
        )
        .unwrap();
        fs::write(
            data_dir.join("SFSE/sfse.ini"),
            "[Debug]\nWriteMinidumps=1\nLogDir=C:\\Users\\Alice\\Logs\n",
        )
        .unwrap();

        // BA2 & Address Library
        fs::write(data_dir.join("Test - Main.ba2"), vec![0u8; 64]).unwrap();
        fs::write(
            data_dir.join("SFSE/Plugins/versionlib-1-16-244-0.bin"),
            b"ADDRLIB",
        )
        .unwrap();

        // Recursive SFSE plugins & configs (depth 4 included, depth 5 excluded)
        fs::write(data_dir.join("SFSE/Plugins/AISS/Nested.dll"), b"MZ").unwrap();
        fs::write(
            data_dir.join("SFSE/Plugins/OSF/Settings/schemas/mod.json"),
            "{\"id\":\"mod\"}\n",
        )
        .unwrap();
        fs::write(
            data_dir.join("SFSE/Plugins/TooDeep/a/b/c/d.json"),
            "{}\n",
        )
        .unwrap();

        // Compact INI/TOML settings + >64KB + binary guards
        fs::write(
            data_dir.join("SFSE/Plugins/SafeSave.ini"),
            "[General]\nbEnabled = 0\nsPath = C:\\Users\\Alice\\Saves\n",
        )
        .unwrap();
        fs::write(
            data_dir.join("SFSE/Plugins/SF-LongerNames.toml"),
            "[Global]\nmaxNameLength = 250\n",
        )
        .unwrap();
        let huge_ini = format!("[Big]\n{}\n", "k = 1\n".repeat(12_000));
        assert!(huge_ini.len() > 64 * 1024);
        fs::write(data_dir.join("SFSE/Plugins/Huge.ini"), huge_ini).unwrap();
        fs::write(
            data_dir.join("SFSE/Plugins/Binary.ini"),
            b"[Bin]\x00val=1\n",
        )
        .unwrap();

        // Expanded tracked_dirs
        fs::write(data_dir.join("Geometries/mesh.geo"), b"GEO").unwrap();
        fs::write(data_dir.join("Materials/mat.mat"), b"MAT").unwrap();
        fs::write(data_dir.join("Vis/cell.uvd"), b"VIS").unwrap();
        fs::write(data_dir.join("Seq/anim.seq"), b"SEQ").unwrap();
        fs::write(data_dir.join("LODSettings/planet.lod"), b"LOD").unwrap();

        let layout = build_direct_layout(&game_root, &docs_root);
        let privacy = PrivacyConfig {
            scrub_usernames: true,
            extra_redact_terms: Vec::new(),
        };
        let before = env_snapshot::build_environment_snapshot(Some(&game_root), &layout, &privacy);
        let snap = &before.snapshot;

        assert!(before.redacted_ini);
        assert_eq!(snap.ba2_archives.len(), 1);
        assert_eq!(snap.ba2_archives[0].filename, "Test - Main.ba2");
        assert_eq!(snap.ba2_archives[0].size_bytes, 64);

        let root_names: Vec<&str> = snap
            .game_root_dlls
            .iter()
            .map(|d| d.filename.as_str())
            .collect();
        assert_eq!(root_names.len(), 7);
        assert!(!root_names.contains(&"Qt5Core.dll"));

        assert_eq!(snap.address_library_files.len(), 1);
        assert_eq!(
            snap.address_library_files[0].filename,
            "versionlib-1-16-244-0.bin"
        );

        let base_ini = snap.ini_starfield_base.as_ref().unwrap();
        assert_eq!(
            base_ini["General"]["api_key"], "<REDACTED>",
            "secret in Starfield.ini must be redacted"
        );
        let sfse_ini = snap.ini_sfse.as_ref().unwrap();
        assert_eq!(
            sfse_ini["Debug"]["LogDir"],
            "C:\\Users\\<USER>\\Logs"
        );

        assert!(snap
            .sfse_dll_plugins
            .iter()
            .any(|d| d.name == "AISS/Nested.dll"));
        assert!(snap
            .sfse_plugin_configs
            .iter()
            .any(|c| c.name == "OSF/Settings/schemas/mod.json"));
        assert!(!snap
            .sfse_plugin_configs
            .iter()
            .any(|c| c.name == "TooDeep/a/b/c/d.json"));

        let safe_save = snap
            .sfse_plugin_configs
            .iter()
            .find(|c| c.name == "SafeSave.ini")
            .unwrap();
        let safe_settings = safe_save.settings.as_ref().unwrap();
        assert_eq!(safe_settings["General.bEnabled"], "0");
        assert_eq!(
            safe_settings["General.sPath"],
            "C:\\Users\\<USER>\\Saves"
        );

        let toml_cfg = snap
            .sfse_plugin_configs
            .iter()
            .find(|c| c.name == "SF-LongerNames.toml")
            .unwrap();
        assert_eq!(
            toml_cfg.settings.as_ref().unwrap()["Global.maxNameLength"],
            "250"
        );

        assert!(snap
            .sfse_plugin_configs
            .iter()
            .find(|c| c.name == "Huge.ini")
            .unwrap()
            .settings
            .is_none());
        assert!(snap
            .sfse_plugin_configs
            .iter()
            .find(|c| c.name == "Binary.ini")
            .unwrap()
            .settings
            .is_none());

        for expected in [
            "Geometries/mesh.geo",
            "Materials/mat.mat",
            "Vis/cell.uvd",
            "Seq/anim.seq",
            "LODSettings/planet.lod",
        ] {
            assert!(
                snap.loose_tracked_files.iter().any(|f| f.path == expected),
                "missing expanded tracked file {}",
                expected
            );
        }

        // Mutate BA2 size and SafeSave.ini setting, then diff
        fs::write(data_dir.join("Test - Main.ba2"), vec![0u8; 128]).unwrap();
        fs::write(
            data_dir.join("SFSE/Plugins/SafeSave.ini"),
            "[General]\nbEnabled = 1\nsPath = C:\\Users\\Alice\\Saves\n",
        )
        .unwrap();
        let after = env_snapshot::build_environment_snapshot(Some(&game_root), &layout, &privacy);
        let diff = env_snapshot::compare_env_snapshots(&before.snapshot, &after.snapshot);
        assert_eq!(
            diff.ba2_archives_changed,
            vec!["MODIFIED: Test - Main.ba2 (resized 64 -> 128 bytes)".to_string()]
        );
        assert_eq!(
            diff.sfse_config_settings_changed,
            vec!["MODIFIED: SafeSave.ini [General.bEnabled]: 0 -> 1".to_string()]
        );
    }

    #[test]
    fn legacy_env_snapshot_json_deserializes_for_diff() {
        let legacy_json = r#"{
            "schema_version": 2,
            "mod_manager": "direct",
            "active_profile": null,
            "starfield_exe_version": "1.16.244.0",
            "managed_mod_names": [],
            "plugins_txt_entries": ["*ModA.esm"],
            "starfield_ccc_entries": [],
            "data_plugin_files": [
                { "name": "ModA.esm", "source": "MyGamesData", "bytes": 1024, "mtime": "2026-12-16T00:00:00Z" }
            ],
            "sfse_dll_plugins": [],
            "sfse_plugin_configs": [],
            "loose_tracked_files": [],
            "loose_summary_only_counts": {},
            "ini_custom_relevant": null,
            "ini_prefs_relevant": null,
            "ini_engine_fixes": null
        }"#;

        let prev: env_snapshot::EnvironmentSnapshot = serde_json::from_str(legacy_json).unwrap();
        assert!(!prev.my_games_data_is_junction_to_game_data);
        assert!(prev.vortex_manifests.is_empty());
        assert!(prev.ba2_archives.is_empty());

        let mut curr = prev.clone();
        curr.mod_manager = ModManagerKind::Vortex;
        curr.managed_mod_names.push("VortexModA".to_string());
        let diff = env_snapshot::compare_env_snapshots(&prev, &curr);
        assert_eq!(
            diff.managed_mods_changed,
            vec!["ADDED: VortexModA".to_string()]
        );
    }
}
