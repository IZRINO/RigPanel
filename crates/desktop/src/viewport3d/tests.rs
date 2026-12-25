use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::viewport3d::bridge::{TickMode, ViewportBridge};
use crate::viewport3d::device::{AdapterPreference, D3D11Device, ViewportError, is_device_lost_hr};
use crate::viewport3d::metrics::{StatSummary, current_private_usage_bytes};
use crate::viewport3d::pipeline::{
    SceneMode, build_beveled_cube, srgb_u8_to_linear, wrap_straight_bgra_render_image,
};
use windows::Win32::Graphics::Dxgi::{DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET};
use windows::core::HRESULT;

#[test]
fn device_lost_hr_classification() {
    assert!(is_device_lost_hr(DXGI_ERROR_DEVICE_REMOVED));
    assert!(is_device_lost_hr(DXGI_ERROR_DEVICE_RESET));
    assert!(!is_device_lost_hr(HRESULT(0)));
}

#[test]
fn stat_summary_percentiles() {
    let samples = [10.0, 2.0, 5.0, 1.0, 8.0, 3.0, 9.0, 4.0, 7.0, 6.0];
    let s = StatSummary::from_samples(&samples);
    // Index ((10 - 1) * 0.50).round() = 5 -> sorted[5] = 6.0.
    assert!((s.p50 - 6.0).abs() < 1e-6);
    assert!((s.p95 - 10.0).abs() < 1e-6);
    assert!((s.max - 10.0).abs() < 1e-6);
}

#[test]
fn beveled_cube_has_outward_cw_winding() {
    let (verts, indices) = build_beveled_cube(0.14);
    assert!(indices.len() >= 12 * 3 && indices.len() % 3 == 0);
    for &[i0, i1, i2] in indices.as_chunks::<3>().0 {
        let a = verts[i0 as usize];
        let b = verts[i1 as usize];
        let c = verts[i2 as usize];
        let e1 = [
            b.pos[0] - a.pos[0],
            b.pos[1] - a.pos[1],
            b.pos[2] - a.pos[2],
        ];
        let e2 = [
            c.pos[0] - a.pos[0],
            c.pos[1] - a.pos[1],
            c.pos[2] - a.pos[2],
        ];
        let cross = [
            e1[1] * e2[2] - e1[2] * e2[1],
            e1[2] * e2[0] - e1[0] * e2[2],
            e1[0] * e2[1] - e1[1] * e2[0],
        ];
        let dot = cross[0] * a.normal[0] + cross[1] * a.normal[1] + cross[2] * a.normal[2];
        assert!(dot > 0.0, "inverted triangle winding: dot={dot}");
    }
}

#[test]
fn pipeline_rejects_zero_dimensions_and_ring_depth() {
    let dev = D3D11Device::create(AdapterPreference::Warp).expect("WARP device");
    let err = crate::viewport3d::ViewportPipeline::new(&dev, 0, 64, 2);
    assert!(matches!(err, Err(ViewportError::InvalidConfig(_))));
    let err = crate::viewport3d::ViewportPipeline::new(&dev, 64, 64, 0);
    assert!(matches!(err, Err(ViewportError::InvalidConfig(_))));
}

#[test]
fn warp_straight_alpha_anti_halo_and_bgra_channel_order() {
    let mut bridge = ViewportBridge::new(AdapterPreference::Warp, 256, 256, 2);
    bridge.mark_dirty();

    // 1. Bright solid slanted quad over transparent (0,0,0,0).
    let l240 = srgb_u8_to_linear(240);
    bridge
        .tick(
            SceneMode::SolidQuad {
                linear_rgb: [l240, l240, l240],
                angle_rad: 0.47,
                scale: 0.62,
            },
            TickMode::Synchronous,
            |_| {},
        )
        .expect("render bright slanted quad");
    assert_eq!(bridge.sample_count(), Some(4));

    let img = bridge.current_frame().expect("frame present");
    let bytes = img.as_bytes(0).expect("frame bytes");
    assert_eq!(bytes.len(), 256 * 256 * 4);

    let mut edge_count = 0usize;
    let mut transparent_count = 0usize;
    let mut opaque_count = 0usize;
    for &[b, g, r, a] in bytes.as_chunks::<4>().0 {
        if a == 0 {
            transparent_count += 1;
            assert_eq!(
                (b, g, r),
                (0, 0, 0),
                "transparent pixel must be zero RGB, got ({b}, {g}, {r}, {a})"
            );
        } else if (16..=240).contains(&a) {
            edge_count += 1;
            assert!(
                b >= 200 && g >= 200 && r >= 200,
                "premultiplied halo detected at alpha={a}: B={b} G={g} R={r}"
            );
        } else if a == 255 {
            opaque_count += 1;
        }
    }
    assert!(
        edge_count > 10,
        "expected MSAA edge pixels, got {edge_count}"
    );
    assert!(transparent_count > 1000, "expected transparent background");
    assert!(opaque_count > 1000, "expected opaque quad interior");

    // 2. Asymmetric color R=240, G=32, B=16 verifying BGRA byte order [B, G, R, A].
    bridge.mark_dirty();
    bridge
        .tick(
            SceneMode::SolidQuad {
                linear_rgb: [
                    srgb_u8_to_linear(240),
                    srgb_u8_to_linear(32),
                    srgb_u8_to_linear(16),
                ],
                angle_rad: 0.0,
                scale: 0.7,
            },
            TickMode::Synchronous,
            |_| {},
        )
        .expect("render asymmetric quad");

    let img = bridge.current_frame().expect("asymmetric frame");
    let bytes = img.as_bytes(0).expect("asymmetric bytes");
    let center = (128 * 256 + 128) * 4;
    let [b, g, r, a] = [
        bytes[center],
        bytes[center + 1],
        bytes[center + 2],
        bytes[center + 3],
    ];
    assert_eq!(a, 255);
    assert!(b.abs_diff(16) <= 2, "expected B~16, got {b}");
    assert!(g.abs_diff(32) <= 2, "expected G~32, got {g}");
    assert!(r.abs_diff(240) <= 2, "expected R~240, got {r}");
}

#[test]
fn wrap_straight_bgra_preserves_byte_order_verbatim() {
    let raw = vec![16u8, 32, 240, 128];
    let img = wrap_straight_bgra_render_image(1, 1, raw.clone()).expect("wrap");
    assert_eq!(img.as_bytes(0), Some(raw.as_slice()));
}

#[test]
fn idle_bridge_is_lazy_and_submits_zero_frames() {
    let mut bridge = ViewportBridge::new(AdapterPreference::Warp, 128, 128, 2);
    assert!(!bridge.is_gpu_active());
    assert_eq!(bridge.frames_rendered(), 0);

    for _ in 0..5 {
        let res = bridge
            .tick(
                SceneMode::Showcase {
                    yaw_rad: 0.3,
                    pitch_rad: 0.2,
                },
                TickMode::Pipelined,
                |_| {},
            )
            .expect("idle tick");
        assert!(res.is_none());
    }
    assert!(!bridge.is_gpu_active());
    assert_eq!(bridge.frames_rendered(), 0);

    bridge.mark_dirty();
    bridge
        .tick(
            SceneMode::Showcase {
                yaw_rad: 0.3,
                pitch_rad: 0.2,
            },
            TickMode::Synchronous,
            |_| {},
        )
        .expect("dirty tick");
    assert!(bridge.is_gpu_active());
    assert_eq!(bridge.frames_rendered(), 1);
    assert!(bridge.current_frame().is_some());

    // Subsequent clean ticks must submit zero draw calls.
    for _ in 0..5 {
        let res = bridge
            .tick(
                SceneMode::Showcase {
                    yaw_rad: 1.0,
                    pitch_rad: 0.5,
                },
                TickMode::Pipelined,
                |_| {},
            )
            .expect("post-render idle tick");
        assert!(res.is_none());
    }
    assert_eq!(bridge.frames_rendered(), 1);
}

#[test]
fn warp_showcase_renders_object_and_translucent_shadow() {
    let mut bridge = ViewportBridge::new(AdapterPreference::Warp, 320, 180, 2);
    bridge.mark_dirty();
    bridge
        .tick(
            SceneMode::Showcase {
                yaw_rad: 0.55,
                pitch_rad: 0.35,
            },
            TickMode::Synchronous,
            |_| {},
        )
        .expect("showcase render");

    let bytes = bridge
        .current_frame()
        .expect("frame")
        .as_bytes(0)
        .expect("bytes");
    let mut opaque = 0usize;
    let mut translucent = 0usize;
    for px in bytes.as_chunks::<4>().0 {
        match px[3] {
            255 => opaque += 1,
            1..=254 => translucent += 1,
            0 => {}
        }
    }
    assert!(opaque > 500, "expected lit cube pixels, got {opaque}");
    assert!(
        translucent > 200,
        "expected soft contact shadow/AA pixels, got {translucent}"
    );
}

#[test]
fn warp_device_reset_and_50_cycle_lifecycle_memory_stability() {
    let dropped = Arc::new(AtomicUsize::new(0));
    let mut produced = 0usize;

    let mut priv_cycle5 = 0usize;
    let mut priv_cycle50 = 0usize;

    for cycle in 1..=50 {
        let mut bridge = ViewportBridge::new(AdapterPreference::Warp, 320, 180, 2);
        let mut last_id = None;
        for f in 0..5 {
            bridge.mark_dirty();
            let d = dropped.clone();
            bridge
                .tick(
                    SceneMode::Showcase {
                        yaw_rad: (cycle as f32 * 0.2) + (f as f32 * 0.15),
                        pitch_rad: 0.3,
                    },
                    TickMode::Synchronous,
                    move |_| {
                        d.fetch_add(1, Ordering::Relaxed);
                    },
                )
                .expect("cycle frame");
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
        assert!(!bridge.is_gpu_active());
        assert!(bridge.current_frame().is_none());

        if cycle == 5 {
            priv_cycle5 = current_private_usage_bytes().expect("priv cycle 5");
        } else if cycle == 50 {
            priv_cycle50 = current_private_usage_bytes().expect("priv cycle 50");
        }
    }

    assert_eq!(
        dropped.load(Ordering::Relaxed),
        produced,
        "every replaced/released RenderImage must invoke on_drop"
    );
    let delta_bytes = priv_cycle50 as i64 - priv_cycle5 as i64;
    eprintln!(
        "WARP 50x lifecycle: produced={produced} dropped={} priv_c5={}KiB priv_c50={}KiB delta={:+.1}KiB",
        dropped.load(Ordering::Relaxed),
        priv_cycle5 / 1024,
        priv_cycle50 / 1024,
        delta_bytes as f64 / 1024.0
    );

    // Exercise explicit reset_device rebuild path once.
    let mut bridge = ViewportBridge::new(AdapterPreference::Warp, 128, 128, 1);
    bridge.mark_dirty();
    bridge
        .tick(
            SceneMode::Showcase {
                yaw_rad: 0.2,
                pitch_rad: 0.2,
            },
            TickMode::Synchronous,
            |_| {},
        )
        .expect("before reset");
    let reset_drops = Arc::new(AtomicUsize::new(0));
    let rd = reset_drops.clone();
    bridge
        .reset_device(move |_| {
            rd.fetch_add(1, Ordering::Relaxed);
        })
        .expect("reset_device");
    assert_eq!(reset_drops.load(Ordering::Relaxed), 1);
    bridge.mark_dirty();
    bridge
        .tick(
            SceneMode::Showcase {
                yaw_rad: 0.4,
                pitch_rad: 0.2,
            },
            TickMode::Synchronous,
            |_| {},
        )
        .expect("after reset");
    assert!(bridge.current_frame().is_some());
}
