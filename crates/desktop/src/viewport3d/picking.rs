use glam::{Vec3, Vec4};

use crate::viewport3d::camera::OrbitCamera;

/// World-space ray in right-handed scene coordinates (`direction` is unit-length).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ray {
    pub origin: Vec3,
    pub direction: Vec3,
}

/// Spherical picking volume in normalized scene space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HotspotVolume {
    pub position: Vec3,
    pub radius: f32,
}

/// Unprojects normalized screen UV (`[0, 1]^2`, top-left origin) into a world-space ray
/// matching D3D11 depth range `[0, 1]`.
pub fn screen_uv_to_ray(uv: [f32; 2], camera: &OrbitCamera, aspect: f32) -> Ray {
    let ndc_x = uv[0] * 2.0 - 1.0;
    let ndc_y = 1.0 - uv[1] * 2.0;

    let inv_vp = camera.vp_matrix(aspect).inverse();
    let near_h = inv_vp * Vec4::new(ndc_x, ndc_y, 0.0, 1.0);
    let far_h = inv_vp * Vec4::new(ndc_x, ndc_y, 1.0, 1.0);

    let near = if near_h.w.abs() > 1e-6 {
        near_h.truncate() / near_h.w
    } else {
        camera.eye_position()
    };
    let far = if far_h.w.abs() > 1e-6 {
        far_h.truncate() / far_h.w
    } else {
        camera.target()
    };

    let direction = (far - near).normalize_or_zero();
    let origin = camera.eye_position();
    Ray { origin, direction }
}

/// Returns the nearest non-negative distance `t` along `ray` intersecting sphere `(center, radius)`.
pub fn ray_sphere_distance(ray: &Ray, center: Vec3, radius: f32) -> Option<f32> {
    let len_sq = ray.direction.length_squared();
    if !radius.is_finite()
        || radius <= 0.0
        || !ray.direction.is_finite()
        || !len_sq.is_finite()
        || len_sq <= 1e-8
    {
        return None;
    }
    let dir = ray.direction.normalize();
    let oc = ray.origin - center;
    let b = oc.dot(dir);
    let c = oc.length_squared() - radius * radius;
    let disc = b * b - c;
    if disc < 0.0 {
        return None;
    }
    let sqrt_disc = disc.sqrt();
    let t0 = -b - sqrt_disc;
    if t0 >= 0.0 {
        return Some(t0);
    }
    let t1 = -b + sqrt_disc;
    if t1 >= 0.0 { Some(0.0) } else { None }
}

/// Returns the index of the nearest hotspot sphere hit by `ray`, if any.
pub fn pick_hotspot(ray: &Ray, hotspots: &[HotspotVolume]) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    for (idx, hotspot) in hotspots.iter().enumerate() {
        if let Some(dist) = ray_sphere_distance(ray, hotspot.position, hotspot.radius)
            && best.is_none_or(|(_, best_dist)| dist < best_dist)
        {
            best = Some((idx, dist));
        }
    }
    best.map(|(idx, _)| idx)
}
