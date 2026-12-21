use super::*;
use chrono::{TimeZone, Utc};
use sf_snapshot_core::bundle::SessionMediaItem;
use sf_snapshot_core::config::{AppConfig, ModManagerKind};
use sf_snapshot_core::discovery::DiscoveredEnvironment;
use sf_snapshot_core::retention::SessionRecord;
use std::collections::HashSet;
use std::future::Future;
use std::path::PathBuf;
use std::pin::pin;
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};

struct ThreadWaker(std::thread::Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

fn block_on<F: Future>(fut: F) -> F::Output {
    let waker = Waker::from(Arc::new(ThreadWaker(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut pinned = pin!(fut);
    loop {
        match pinned.as_mut().poll(&mut cx) {
            Poll::Ready(val) => return val,
            Poll::Pending => std::thread::park(),
        }
    }
}

struct HeadlessRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
}

impl HeadlessRenderer {
    fn new() -> Self {
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
        #[cfg(windows)]
        if std::env::var_os("WGPU_BACKEND").is_none() {
            desc.backends = wgpu::Backends::DX12;
        }
        let instance = wgpu::Instance::new(desc);
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .or_else(|_| {
            block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: None,
                force_fallback_adapter: true,
                apply_limit_buckets: false,
            }))
        })
        .expect("No wgpu adapter available (neither hardware nor fallback)");

        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("Failed to create wgpu device");

        Self { device, queue }
    }

    fn render_app(&self, width: u32, height: u32, app: &mut SnapshotApp) -> image::RgbaImage {
        let ctx = egui::Context::default();
        apply_starfield_theme(&ctx);

        let mut renderer = egui_wgpu::Renderer::new(
            &self.device,
            wgpu::TextureFormat::Rgba8Unorm,
            egui_wgpu::RendererOptions::default(),
        );

        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ui_audit_target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

        let screen_rect =
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width as f32, height as f32));

        let mut final_image: Option<image::RgbaImage> = None;

        for frame_idx in 0..4_u32 {
            let mut input = egui::RawInput {
                screen_rect: Some(screen_rect),
                time: Some(f64::from(frame_idx) * 0.1),
                focused: true,
                ..Default::default()
            };
            let vp = input.viewports.entry(egui::ViewportId::ROOT).or_default();
            vp.native_pixels_per_point = Some(1.0);
            vp.inner_rect = Some(screen_rect);

            let mut full_output = ctx.run_ui(input, |ui| {
                app.run_logic_step(ui.ctx());
                app.render_ui(ui);
            });

            for (id, deltas) in &full_output.textures_delta.set {
                for delta in deltas {
                    renderer.update_texture(&self.device, &self.queue, *id, delta);
                }
            }

            if frame_idx == 3 {
                let paint_jobs = ctx.tessellate(full_output.shapes, 1.0);
                let screen_descriptor = egui_wgpu::ScreenDescriptor {
                    size_in_pixels: [width, height],
                    pixels_per_point: 1.0,
                };

                let mut encoder =
                    self.device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("ui_audit_encoder"),
                        });
                let user_cmds = renderer.update_buffers(
                    &self.device,
                    &self.queue,
                    &mut encoder,
                    &paint_jobs,
                    &screen_descriptor,
                );

                {
                    let rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("ui_audit_pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color {
                                    r: 13.0 / 255.0,
                                    g: 19.0 / 255.0,
                                    b: 31.0 / 255.0,
                                    a: 1.0,
                                }),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    let mut rpass = rpass.forget_lifetime();
                    renderer.render(&mut rpass, &paint_jobs, &screen_descriptor);
                }

                let unpadded_bpr = width * 4;
                let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
                let padded_bpr = unpadded_bpr.div_ceil(align) * align;

                let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("ui_audit_staging"),
                    size: u64::from(padded_bpr) * u64::from(height),
                    usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });

                encoder.copy_texture_to_buffer(
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyBufferInfo {
                        buffer: &staging,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(padded_bpr),
                            rows_per_image: Some(height),
                        },
                    },
                    wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                );

                self.queue
                    .submit(user_cmds.into_iter().chain(std::iter::once(encoder.finish())));

                let slice = staging.slice(..);
                let (tx, rx) = mpsc::channel();
                slice.map_async(wgpu::MapMode::Read, move |res| {
                    let _ = tx.send(res);
                });
                self.device
                    .poll(wgpu::PollType::wait_indefinitely())
                    .expect("Failed to poll wgpu device");
                rx.recv()
                    .expect("Staging map callback dropped")
                    .expect("Failed to map staging buffer");

                let mapped = slice
                    .get_mapped_range()
                    .expect("Failed to read mapped staging buffer");
                let mut pixels = Vec::with_capacity((unpadded_bpr * height) as usize);
                for row in 0..height as usize {
                    let start = row * padded_bpr as usize;
                    let end = start + unpadded_bpr as usize;
                    pixels.extend_from_slice(&mapped[start..end]);
                }
                drop(mapped);
                staging.unmap();

                final_image = Some(
                    image::RgbaImage::from_raw(width, height, pixels)
                        .expect("RGBA buffer size mismatch"),
                );
            }

            for id in &full_output.textures_delta.free {
                renderer.free_texture(id);
            }
            full_output.textures_delta.clear();
        }

        final_image.expect("Final frame was not rendered")
    }
}

fn fixture_output_root() -> PathBuf {
    PathBuf::from(r"C:\Users\StarbornCommander\Documents\Starfield Session Snapshots")
}

fn fixture_discovered() -> DiscoveredEnvironment {
    DiscoveredEnvironment {
        os_name: "Windows 11".to_string(),
        platform_tag: "windows-x86_64".to_string(),
        game_root: Some(PathBuf::from(
            r"C:\Program Files (x86)\Steam\steamapps\common\Starfield",
        )),
        docs_root: Some(PathBuf::from(
            r"C:\Users\StarbornCommander\Documents\My Games\Starfield",
        )),
        plugins_txt: Some(PathBuf::from(
            r"C:\Users\StarbornCommander\AppData\Local\Starfield\Plugins.txt",
        )),
        wine_prefix: None,
        detected_mod_manager: ModManagerKind::Mo2,
        mo2_instance_dir: Some(PathBuf::from(
            r"C:\Modding\MO2\Instances\Starfield_DarkStar_Overhaul_v4",
        )),
        vortex_deployment_json: None,
        vortex_manifests: Vec::new(),
        media_dirs: vec![
            PathBuf::from(r"C:\Users\StarbornCommander\Pictures\Starfield"),
            PathBuf::from(r"C:\Users\StarbornCommander\Videos\NVIDIA\Starfield"),
        ],
    }
}

fn fixture_config() -> AppConfig {
    let mut cfg = AppConfig {
        first_run_completed: true,
        ..Default::default()
    };
    cfg.paths.output_root = Some(fixture_output_root());
    cfg.mod_manager.kind = ModManagerKind::Mo2;
    cfg.watcher.watched_processes = vec!["RTSS.exe".to_string(), "SpecialK64.exe".to_string()];
    cfg.watcher.show_collect_popup = true;
    cfg.watcher.start_on_login = true;
    cfg.media.enabled = true;
    cfg.media.ffmpeg_slice_enabled = true;
    cfg.media.ffmpeg_target_mb = 8;
    cfg.media.watch_dirs = vec![
        PathBuf::from(
            r"D:\Captures\OBS\Starfield_DarkStar_Playtest_Recordings\2026-12",
        ),
        PathBuf::from(
            r"C:\Users\StarbornCommander\Documents\ShareX\Screenshots\Starfield_Builds",
        ),
    ];
    cfg.privacy.scrub_usernames = false;
    cfg.privacy.extra_redact_terms = vec![
        "StarbornCommander".to_string(),
        "DESKTOP-7K9Q2M1".to_string(),
    ];
    cfg
}

fn make_session(
    session_id: &str,
    archived: bool,
    pinned: bool,
    bytes: u64,
    ts: (i32, u32, u32, u32, u32, u32),
    crash_count: usize,
    papyrus_errors: usize,
) -> SessionRecord {
    let out = fixture_output_root();
    let path = if archived {
        out.join("archive").join(format!("{}.zip", session_id))
    } else {
        out.join("sessions").join(session_id)
    };
    let (year, month, day, hour, min, sec) = ts;
    SessionRecord {
        session_id: session_id.to_string(),
        path,
        archived,
        pinned,
        bytes,
        timestamp_utc: Utc
            .with_ymd_and_hms(year, month, day, hour, min, sec)
            .unwrap(),
        crash_count,
        papyrus_errors,
        env_fingerprint: Some("a8c3f19b".to_string()),
    }
}

fn fixture_sessions() -> Vec<SessionRecord> {
    let mut sessions = vec![
        make_session(
            "session_2026-12-12_224108_darkstar_overhaul_shattered_space_ctd_audit",
            false,
            true,
            248_512_910,
            (2026, 12, 12, 22, 41, 8),
            2,
            142,
        ),
        make_session(
            "session_2026-12-12_191522_new_atlantis_shipbuilder_runtime_inspector",
            false,
            false,
            13_463_715,
            (2026, 12, 12, 19, 15, 22),
            0,
            17,
        ),
        make_session(
            "session_2026-12-11_231045_akila_city_sfse_plugins_full_papyrus_capture",
            false,
            true,
            52_320_133,
            (2026, 12, 11, 23, 10, 45),
            1,
            2484,
        ),
        make_session(
            "session_2026-12-11_174402_neon_core_vendor_loop_test",
            false,
            false,
            1_101_004,
            (2026, 12, 11, 17, 44, 2),
            0,
            3,
        ),
        make_session(
            "session_2026-12-10_213319_shattered_space_dazra_benchmark",
            false,
            false,
            28_730_982,
            (2026, 12, 10, 21, 33, 19),
            0,
            0,
        ),
        make_session(
            "session_2026-12-10_141205_cydonia_outpost_cargo_links",
            false,
            false,
            398_458,
            (2026, 12, 10, 14, 12, 5),
            4,
            56,
        ),
    ];

    // Populate 48 more realistic sessions (54 total) to stress dense-list scrolling & tabular alignment
    let scenarios = [
        "vectera_prologue_clean_profile",
        "jemison_orbit_space_combat_hud_telemetry",
        "creation_kit_esm_hot_reload_verification",
        "paradiso_lighting_lut_pass_ultra",
        "serpentis_system_boarding_loop_stress",
        "starborn_temple_papyrus_trace_long",
        "vortex_deployment_baseline_check",
        "hopetown_shipyard_interior_cell_walk",
    ];
    for idx in 0..48_u32 {
        let day = 9_u32.saturating_sub(idx / 6).max(1);
        let hour = (22 - (idx % 6) * 3) % 24;
        let min = (idx * 7) % 60;
        let sec = (idx * 13) % 60;
        let archived = idx >= 18;
        let pinned = idx % 11 == 0;
        let crashes = if idx % 9 == 0 { 1 + (idx as usize % 3) } else { 0 };
        let papyrus = if idx % 4 == 0 { (idx as usize + 1) * 19 } else { 0 };
        let bytes = if archived {
            420_000 + u64::from(idx) * 95_123
        } else {
            950_000 + u64::from(idx) * 1_412_345
        };
        let slug = scenarios[idx as usize % scenarios.len()];
        let sid = format!(
            "session_2026-11-{:02}_{:02}{:02}{:02}_{}_{:02}",
            day, hour, min, sec, slug, idx + 1
        );
        sessions.push(make_session(
            &sid,
            archived,
            pinned,
            bytes,
            (2026, 11, day, hour, min, sec),
            crashes,
            papyrus,
        ));
    }
    sessions
}

fn fixture_session_telemetry(sessions: &[SessionRecord]) -> HashMap<String, SessionTelemetryMeta> {
    let mut map = HashMap::new();
    for (idx, rec) in sessions.iter().enumerate() {
        if rec.archived {
            continue;
        }
        let meta = match idx {
            0 => SessionTelemetryMeta {
                papyrus_full_log: true,
                papyrus_full_bytes: 18_420_112,
                jsonl_files: vec![
                    "sfse_logs/RuntimeInspector_20261212_224108.jsonl".to_string(),
                    "sfse_data_logs/DarkStar/telemetry_events.jsonl".to_string(),
                ],
                truncation_notes: Vec::new(),
            },
            1 => SessionTelemetryMeta {
                papyrus_full_log: true,
                papyrus_full_bytes: 3_112_960,
                jsonl_files: vec![
                    "sfse_logs/RuntimeInspector_20261212_191522.jsonl".to_string(),
                ],
                truncation_notes: Vec::new(),
            },
            2 => SessionTelemetryMeta {
                papyrus_full_log: true,
                papyrus_full_bytes: 52_428_110,
                jsonl_files: vec![
                    "sfse_logs/RuntimeInspector_20261211_231045.jsonl".to_string(),
                ],
                truncation_notes: vec![
                    "Papyrus.0.log exceeded 50 MB safety cap (64812032 bytes); kept newest line-aligned 52428110 bytes"
                        .to_string(),
                ],
            },
            _ if idx % 3 == 0 => SessionTelemetryMeta {
                papyrus_full_log: true,
                papyrus_full_bytes: 1_240_000,
                jsonl_files: Vec::new(),
                truncation_notes: Vec::new(),
            },
            _ => SessionTelemetryMeta::default(),
        };
        map.insert(rec.session_id.clone(), meta);
    }
    map
}

fn build_fixture_app(tab: Tab, sessions: Vec<SessionRecord>, cfg: AppConfig) -> SnapshotApp {
    let mut shared_state = SharedWatcherState::new(
        cfg.clone(),
        PathBuf::from(r"C:\Users\StarbornCommander\AppData\Roaming\StarfieldSessionSnapshot\config.toml"),
    );
    shared_state.sessions_dirty = false;
    shared_state.last_message = if sessions.is_empty() {
        "Ready — watching for Starfield.exe (poll 5s)".to_string()
    } else {
        "Captured session_2026-12-12_224108_darkstar_overhaul_shattered_space_ctd_audit (crashes: 2, papyrus: 142, full Papyrus + 2 .jsonl)".to_string()
    };

    let session_telemetry = fixture_session_telemetry(&sessions);
    let selected_session_id = sessions.first().map(|s| s.session_id.clone());

    SnapshotApp {
        shared: Arc::new(Mutex::new(shared_state)),
        paused: Arc::new(AtomicBool::new(false)),
        shutdown: Arc::new(AtomicBool::new(false)),
        tray: None,
        window_visible: true,
        pending_initial_hide: false,
        cloaked_for_initial_hide: false,
        restore_repaints_remaining: 0,
        focus_pending_after_show: false,
        show_window_requested: Arc::new(AtomicBool::new(false)),
        tab,
        discovered: fixture_discovered(),
        sessions,
        session_telemetry,
        selected_session_id,
        session_filter: String::new(),
        zip_scrub_usernames: cfg.export.zip_scrub_usernames_default,
        new_watched_proc: String::new(),
        new_redact_term: String::new(),
        status_toast: None,
        update_cooldown_notice: false,
        bundle_picker: None,
        delete_confirm: None,
        show_update_modal: false,
    }
}

fn fixture_bundle_picker() -> BundlePickerState {
    let base = fixture_output_root()
        .join("sessions")
        .join("session_2026-12-12_224108_darkstar_overhaul_shattered_space_ctd_audit");
    let item = |rel: &str, bytes: u64| SessionMediaItem {
        relative_path: rel.to_string(),
        full_path: base.join(rel.replace('/', "\\")),
        bytes,
    };
    BundlePickerState {
        session_id: "session_2026-12-12_224108_darkstar_overhaul_shattered_space_ctd_audit"
            .to_string(),
        media_items: vec![
            (item("media/Starfield_2026-12-12_22-14-03_new_atlantis_ctd.png", 4_312_884), true),
            (item("media/Starfield_2026-12-12_22-38-51_load_order_menu.png", 3_108_412), true),
            (item("media/Starfield_2026-12-12_22-40-59_freeze_frame.jpg", 1_450_220), false),
            (item("media/Starfield_Replay_2026-12-12_22-41-05_720p_slice.mp4", 7_864_320), false),
            (item("media/Starfield_Desktop_HUD_Overlay_Debug_Capture_01.png", 2_691_072), false),
            (item("media/Starfield_2026-12-12_22-41-07_crash_dialog.png", 984_512), false),
        ],
        scrub_usernames: true,
    }
}

fn fixture_delete_confirm() -> DeleteConfirmState {
    let sid = "session_2026-12-12_224108_darkstar_overhaul_shattered_space_ctd_audit";
    DeleteConfirmState {
        session_id: sid.to_string(),
        path: fixture_output_root().join("sessions").join(sid),
        archived: false,
    }
}

fn verify_and_maybe_save(
    renderer: &HeadlessRenderer,
    name: &str,
    width: u32,
    height: u32,
    app: &mut SnapshotApp,
    out_dir: Option<&std::path::Path>,
) {
    let img = renderer.render_app(width, height, app);
    assert_eq!(img.width(), width, "{name}: width mismatch");
    assert_eq!(img.height(), height, "{name}: height mismatch");

    let mut distinct = HashSet::new();
    for px in img.pixels() {
        distinct.insert(px.0);
        if distinct.len() >= 16 {
            break;
        }
    }
    assert!(
        distinct.len() >= 16,
        "{name}: expected rich rendered UI (>=16 distinct colors), found {}",
        distinct.len()
    );

    if let Some(dir) = out_dir {
        std::fs::create_dir_all(dir).expect("Failed to create UI audit output directory");
        let path = dir.join(format!("{name}.png"));
        img.save(&path)
            .unwrap_or_else(|e| panic!("Failed to save {}: {e}", path.display()));
    }
}

#[test]
fn ui_audit_capture_all_views() {
    let renderer = HeadlessRenderer::new();
    let out_dir = std::env::var_os("SF_UI_AUDIT_DIR").map(|raw| {
        let p = PathBuf::from(raw);
        if p.is_absolute() {
            p
        } else {
            let ws_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .and_then(|p| p.parent())
                .unwrap_or_else(|| std::path::Path::new("."));
            ws_root.join(p)
        }
    });
    let out_ref = out_dir.as_deref();

    let cfg = fixture_config();
    let dense = fixture_sessions();
    assert!(dense.len() >= 50, "expected dense fixture with >= 50 sessions");

    let viewports: &[(&str, u32, u32)] = &[
        ("compact", 720, 540),
        ("standard", 960, 680),
        ("wide", 1280, 800),
    ];

    for &(tag, w, h) in viewports {
        let mut app_dense = build_fixture_app(Tab::Sessions, dense.clone(), cfg.clone());
        verify_and_maybe_save(&renderer, &format!("sessions_dense_{tag}"), w, h, &mut app_dense, out_ref);

        let mut app_empty = build_fixture_app(Tab::Sessions, Vec::new(), cfg.clone());
        verify_and_maybe_save(&renderer, &format!("sessions_empty_{tag}"), w, h, &mut app_empty, out_ref);

        let mut app_err = build_fixture_app(Tab::Sessions, dense.clone(), cfg.clone());
        app_err.zip_scrub_usernames = false;
        {
            let mut st = app_err.shared.lock().unwrap();
            st.status = WatcherStatus::Error(
                "Collection failed: Access denied reading Documents\\My Games\\Starfield\\StarfieldCustom.ini"
                    .to_string(),
            );
            st.last_message =
                "Collection failed: Access denied reading StarfieldCustom.ini".to_string();
        }
        verify_and_maybe_save(&renderer, &format!("sessions_error_warn_{tag}"), w, h, &mut app_err, out_ref);

        let mut app_setup = build_fixture_app(Tab::Setup, dense.clone(), cfg.clone());
        verify_and_maybe_save(&renderer, &format!("setup_{tag}"), w, h, &mut app_setup, out_ref);

        let mut app_media = build_fixture_app(Tab::Media, dense.clone(), cfg.clone());
        verify_and_maybe_save(&renderer, &format!("media_{tag}"), w, h, &mut app_media, out_ref);

        let mut app_retention = build_fixture_app(Tab::Retention, dense.clone(), cfg.clone());
        verify_and_maybe_save(&renderer, &format!("retention_{tag}"), w, h, &mut app_retention, out_ref);
    }

    // Active game-running watcher state
    let mut app_running = build_fixture_app(Tab::Sessions, dense.clone(), cfg.clone());
    app_running.shared.lock().unwrap().status = WatcherStatus::GameRunning {
        pid: 18492,
        started_utc: Utc.with_ymd_and_hms(2026, 12, 12, 21, 15, 0).unwrap(),
    };
    verify_and_maybe_save(&renderer, "sessions_game_running_standard", 960, 680, &mut app_running, out_ref);

    // Modals at compact (720x540), standard (960x680), and wide (1280x800)
    for &(tag, w, h) in &[("compact", 720, 540), ("standard", 960, 680), ("wide", 1280, 800)] {
        let mut app_bundle = build_fixture_app(Tab::Sessions, dense.clone(), cfg.clone());
        app_bundle.bundle_picker = Some(fixture_bundle_picker());
        verify_and_maybe_save(&renderer, &format!("modal_bundle_picker_{tag}"), w, h, &mut app_bundle, out_ref);
    }

    for &(tag, w, h) in &[("compact", 720, 540), ("standard", 960, 680)] {
        let mut app_delete = build_fixture_app(Tab::Sessions, dense.clone(), cfg.clone());
        app_delete.delete_confirm = Some(fixture_delete_confirm());
        verify_and_maybe_save(&renderer, &format!("modal_delete_confirm_{tag}"), w, h, &mut app_delete, out_ref);
    }

    let mut app_collect_ok = build_fixture_app(Tab::Sessions, dense.clone(), cfg.clone());
    app_collect_ok.shared.lock().unwrap().collect_popup = CollectPopupState::Finished {
        ok: true,
        skipped: false,
        headline: "Snapshot Verified & Saved".to_string(),
        details: "Session: session_2026-12-12_224108_darkstar_overhaul_shattered_space_ctd_audit\nEnv Fingerprint: a8c3f19b\nCrash Logs: 2 | Papyrus Errors: 142 | Media: 4\nFull Papyrus.0.log: Captured | Telemetry (.jsonl): 2".to_string(),
        session_id: Some("session_2026-12-12_224108_darkstar_overhaul_shattered_space_ctd_audit".to_string()),
        session_dir: Some(
            fixture_output_root()
                .join("sessions")
                .join("session_2026-12-12_224108_darkstar_overhaul_shattered_space_ctd_audit"),
        ),
    };
    verify_and_maybe_save(&renderer, "modal_collect_ok_standard", 960, 680, &mut app_collect_ok, out_ref);

    let mut app_collect_err = build_fixture_app(Tab::Sessions, dense, cfg);
    app_collect_err.shared.lock().unwrap().collect_popup = CollectPopupState::Finished {
        ok: false,
        skipped: false,
        headline: "Snapshot Failed".to_string(),
        details: "Collection failed: Access denied reading Documents\\My Games\\Starfield\\StarfieldCustom.ini".to_string(),
        session_id: None,
        session_dir: None,
    };
    verify_and_maybe_save(&renderer, "modal_collect_err_standard", 960, 680, &mut app_collect_err, out_ref);
}
