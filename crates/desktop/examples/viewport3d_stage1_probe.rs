#[cfg(windows)]
#[allow(dead_code, unused_imports)]
#[path = "../src/viewport3d/mod.rs"]
mod viewport3d;

#[cfg(windows)]
fn main() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use viewport3d::{
        AdapterPreference, D3D11Device, FrameTimings, SceneMode, TickMode, TimingsSummary,
        ViewportBridge, ViewportPipeline, current_private_usage_bytes, srgb_u8_to_linear,
    };

    const RESOLUTIONS: [(u32, u32); 3] = [(640, 360), (960, 480), (1280, 720)];
    const RING_DEPTHS: [usize; 2] = [2, 3];
    const WARMUP_FRAMES: usize = 10;
    const MEASURED_FRAMES: usize = 120;
    const BUDGET_MS: f64 = 8.33;

    let adapters = [
        ("HardwareThenWarp", AdapterPreference::HardwareThenWarp),
        ("Warp", AdapterPreference::Warp),
    ];

    println!("=== RigPanel P6-A Stage 1 Probe (Offscreen D3D11 -> Straight-BGRA RenderImage) ===");
    println!("Target budget: {BUDGET_MS:.2} ms (120 FPS full-frame budget)");
    println!("Warmup frames: {WARMUP_FRAMES} | Measured frames: {MEASURED_FRAMES}");
    println!();

    for (label, pref) in adapters {
        let dev = D3D11Device::create(pref).expect("create D3D11Device");
        let info = dev.adapter_info();
        println!("--------------------------------------------------------------------");
        println!(
            "Adapter [{label}]: {} | software={} | FL={} | vendor=0x{:04x} device=0x{:04x} | vram={} MiB",
            info.description,
            info.is_software,
            info.feature_level_label(),
            info.vendor_id,
            info.device_id,
            info.dedicated_video_memory_bytes / (1024 * 1024)
        );

        // 1. Straight-alpha anti-halo check + asymmetric BGRA channel-order check.
        let mut check_pipe = ViewportPipeline::new(&dev, 256, 256, 2).expect("check pipeline");
        let l240 = srgb_u8_to_linear(240);
        let quad = check_pipe
            .render_frame(
                &dev,
                SceneMode::SolidQuad {
                    linear_rgb: [l240, l240, l240],
                    angle_rad: 0.47,
                    scale: 0.62,
                },
                true,
            )
            .expect("straight-alpha quad");
        let q_bytes = quad
            .image
            .as_ref()
            .expect("image")
            .as_bytes(0)
            .expect("bytes");
        let mut edge_count = 0usize;
        let mut edge_min = 255u8;
        let mut edge_max = 0u8;
        let mut zero_alpha_bad = 0usize;
        let mut halo_fail = 0usize;
        for &[b, g, r, a] in q_bytes.as_chunks::<4>().0 {
            if a == 0 {
                if b != 0 || g != 0 || r != 0 {
                    zero_alpha_bad += 1;
                }
            } else if (16..=240).contains(&a) {
                edge_count += 1;
                edge_min = edge_min.min(b).min(g).min(r);
                edge_max = edge_max.max(b).max(g).max(r);
                if b < 200 || g < 200 || r < 200 {
                    halo_fail += 1;
                }
            }
        }
        let asym = check_pipe
            .render_frame(
                &dev,
                SceneMode::SolidQuad {
                    linear_rgb: [
                        srgb_u8_to_linear(240),
                        srgb_u8_to_linear(32),
                        srgb_u8_to_linear(16),
                    ],
                    angle_rad: 0.0,
                    scale: 0.7,
                },
                true,
            )
            .expect("asymmetric quad");
        let a_bytes = asym
            .image
            .as_ref()
            .expect("image")
            .as_bytes(0)
            .expect("bytes");
        let c = (128 * 256 + 128) * 4;
        let [cb, cg, cr, ca] = [a_bytes[c], a_bytes[c + 1], a_bytes[c + 2], a_bytes[c + 3]];
        let bgra_ok =
            ca == 255 && cb.abs_diff(16) <= 2 && cg.abs_diff(32) <= 2 && cr.abs_diff(240) <= 2;

        println!(
            "Correctness: msaa={}x | straight_alpha_edges={edge_count} (min_bgr={edge_min}, max_bgr={edge_max}, halo_fail={halo_fail}, bad_zero_alpha={zero_alpha_bad}) | bgra_center=[B={cb},G={cg},R={cr},A={ca}] ok={bgra_ok}",
            check_pipe.sample_count()
        );
        assert_eq!(halo_fail, 0, "straight-alpha halo detected on {label}");
        assert_eq!(
            zero_alpha_bad, 0,
            "non-zero RGB on alpha=0 pixel on {label}"
        );
        assert!(bgra_ok, "BGRA channel order mismatch on {label}");
        drop(check_pipe);

        // 2. Idle 0-frame confirmation.
        let mut idle_bridge = ViewportBridge::new(pref, 640, 360, 2);
        let mut idle_ticks = 0usize;
        for _ in 0..10 {
            if idle_bridge
                .tick(
                    SceneMode::Showcase {
                        yaw_rad: 0.3,
                        pitch_rad: 0.25,
                    },
                    TickMode::Pipelined,
                    |_| {},
                )
                .expect("idle tick")
                .is_some()
            {
                idle_ticks += 1;
            }
        }
        println!(
            "Idle gate: gpu_active={} rendered={} ticks_submitted={idle_ticks}",
            idle_bridge.is_gpu_active(),
            idle_bridge.frames_rendered()
        );
        idle_bridge.release_gpu_resources(|_| {});

        // 3. Resolution x Ring Depth benchmark matrix (120 frames each).
        println!();
        println!(
            "{:<10} {:>4} {:>4} | {:>17} | {:>17} | {:>17} | {:>17} | {:>17} | {:>17} | {:>17} | {:>6}",
            "Resolution",
            "Ring",
            "MSAA",
            "Pass1 p50/95/mx",
            "Pass2 p50/95/mx",
            "Copy  p50/95/mx",
            "Map   p50/95/mx",
            "Wrap  p50/95/mx",
            "Total p50/95/mx",
            "GPU   p50/95/mx",
            "<=8.33"
        );
        for (w, h) in RESOLUTIONS {
            for ring in RING_DEPTHS {
                let mut pipe = ViewportPipeline::new(&dev, w, h, ring).expect("matrix pipeline");
                for i in 0..WARMUP_FRAMES {
                    let yaw = i as f32 * 0.05;
                    let _ = pipe
                        .render_frame(
                            &dev,
                            SceneMode::Showcase {
                                yaw_rad: yaw,
                                pitch_rad: 0.32,
                            },
                            false,
                        )
                        .expect("warmup frame");
                }

                let mut samples = Vec::<FrameTimings>::with_capacity(MEASURED_FRAMES);
                for i in 0..MEASURED_FRAMES {
                    let yaw = (WARMUP_FRAMES + i) as f32 * 0.05;
                    let frame = pipe
                        .render_frame(
                            &dev,
                            SceneMode::Showcase {
                                yaw_rad: yaw,
                                pitch_rad: 0.32,
                            },
                            false,
                        )
                        .expect("measured frame");
                    samples.push(frame.timings);
                }

                let s = TimingsSummary::from_frames(&samples);
                let fmt_s = |st: viewport3d::StatSummary| {
                    format!("{:5.2}/{:5.2}/{:5.2}", st.p50, st.p95, st.max)
                };
                let gpu_str = s
                    .gpu_total
                    .map(fmt_s)
                    .unwrap_or_else(|| "  n/a/  n/a/  n/a".to_string());
                let pass_budget = if s.total_bridge.p95 <= BUDGET_MS {
                    "PASS"
                } else {
                    "OVER"
                };
                println!(
                    "{:<10} {:>4} {:>3}x | {} | {} | {} | {} | {} | {} | {} | {:>6}",
                    format!("{w}x{h}"),
                    ring,
                    pipe.sample_count(),
                    fmt_s(s.pass1_draw),
                    fmt_s(s.pass2_resolve),
                    fmt_s(s.copy_to_staging),
                    fmt_s(s.map_and_cpu_copy),
                    fmt_s(s.render_image_wrap),
                    fmt_s(s.total_bridge),
                    gpu_str,
                    pass_budget
                );
            }
        }
        drop(dev);

        // 4. 50x Page-Switch Lifecycle & Memory Stability check (1280x720, ring=2).
        let dropped = Arc::new(AtomicUsize::new(0));
        let mut produced = 0usize;
        let mut priv_c5 = 0usize;
        let mut priv_c50 = 0usize;
        for cycle in 1..=50 {
            let mut bridge = ViewportBridge::new(pref, 1280, 720, 2);
            let mut last_id = None;
            for f in 0..5 {
                bridge.mark_dirty();
                let d = dropped.clone();
                bridge
                    .tick(
                        SceneMode::Showcase {
                            yaw_rad: cycle as f32 * 0.1 + f as f32 * 0.08,
                            pitch_rad: 0.32,
                        },
                        TickMode::Synchronous,
                        move |_| {
                            d.fetch_add(1, Ordering::Relaxed);
                        },
                    )
                    .expect("lifecycle tick");
                let id = bridge.current_frame().expect("frame").id;
                if last_id != Some(id) {
                    produced += 1;
                    last_id = Some(id);
                }
            }
            let d = dropped.clone();
            bridge.release_gpu_resources(move |_| {
                d.fetch_add(1, Ordering::Relaxed);
            });
            if cycle == 5 {
                priv_c5 = current_private_usage_bytes().expect("priv cycle 5");
            } else if cycle == 50 {
                priv_c50 = current_private_usage_bytes().expect("priv cycle 50");
            }
        }
        let delta_bytes = priv_c50 as i64 - priv_c5 as i64;
        println!(
            "50x Lifecycle (1280x720 ring=2): produced={produced} dropped={} | priv_c5={:.2} MiB ({} KiB) -> priv_c50={:.2} MiB ({} KiB) | delta={:+.1} KiB ({:+.3} MiB)",
            dropped.load(Ordering::Relaxed),
            priv_c5 as f64 / (1024.0 * 1024.0),
            priv_c5 / 1024,
            priv_c50 as f64 / (1024.0 * 1024.0),
            priv_c50 / 1024,
            delta_bytes as f64 / 1024.0,
            delta_bytes as f64 / (1024.0 * 1024.0)
        );
        println!();
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("viewport3d_stage1_probe is Windows-only.");
}
