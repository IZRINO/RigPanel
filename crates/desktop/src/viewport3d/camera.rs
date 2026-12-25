use glam::{Mat4, Vec3, Vec4};
use rigpanel_platform::{DeviceModelSpec, ModelCameraPreset};

pub const MIN_PITCH_DEG: f32 = -85.0;
pub const MAX_PITCH_DEG: f32 = 85.0;
pub const MIN_DISTANCE: f32 = 0.5;
pub const MAX_DISTANCE: f32 = 20.0;
pub const MIN_FOV_DEG: f32 = 20.0;
pub const MAX_FOV_DEG: f32 = 90.0;

pub const DEFAULT_YAW_DEG: f32 = 32.0;
pub const DEFAULT_PITCH_DEG: f32 = 20.0;
pub const DEFAULT_DISTANCE: f32 = 3.2;
pub const DEFAULT_FOV_DEG: f32 = 38.0;

const DAMPING_HZ: f32 = 12.0;
const ANGLE_EPS: f32 = 1e-4;
const DIST_EPS: f32 = 1e-4;
const TARGET_EPS: f32 = 1e-4;
const FOV_EPS: f32 = 1e-4;

/// Instantaneous camera pose passed to [`crate::viewport3d::SceneMode::LoadedModel`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraPose {
    pub eye: Vec3,
    pub target: Vec3,
    pub fov_y_rad: f32,
}

impl CameraPose {
    pub fn view_matrix(self) -> Mat4 {
        mat4_look_at_rh(self.eye, self.target, Vec3::Y)
    }

    pub fn proj_matrix(self, aspect: f32) -> Mat4 {
        mat4_perspective_rh(self.fov_y_rad, aspect.max(1e-4), 0.1, 40.0)
    }

    pub fn vp_matrix(self, aspect: f32) -> Mat4 {
        self.proj_matrix(aspect) * self.view_matrix()
    }
}

pub(crate) fn mat4_look_at_rh(eye: Vec3, center: Vec3, up: Vec3) -> Mat4 {
    let f = (center - eye).normalize_or_zero();
    let s = f.cross(up).normalize_or_zero();
    let u = s.cross(f);
    Mat4::from_cols(
        Vec4::new(s.x, u.x, -f.x, 0.0),
        Vec4::new(s.y, u.y, -f.y, 0.0),
        Vec4::new(s.z, u.z, -f.z, 0.0),
        Vec4::new(-s.dot(eye), -u.dot(eye), f.dot(eye), 1.0),
    )
}

/// Right-handed perspective projection matching D3D11 depth range `[0, 1]`.
pub(crate) fn mat4_perspective_rh(fov_y_rad: f32, aspect: f32, z_near: f32, z_far: f32) -> Mat4 {
    let (sin_half, cos_half) = (0.5 * fov_y_rad).sin_cos();
    let h = cos_half / sin_half.max(1e-6);
    let w = h / aspect.max(1e-4);
    let r = z_far / (z_near - z_far);
    Mat4::from_cols(
        Vec4::new(w, 0.0, 0.0, 0.0),
        Vec4::new(0.0, h, 0.0, 0.0),
        Vec4::new(0.0, 0.0, r, -1.0),
        Vec4::new(0.0, 0.0, r * z_near, 0.0),
    )
}

/// Named built-in or plugin-provided camera view preset.
#[derive(Debug, Clone, PartialEq)]
pub struct CameraPreset {
    pub id: String,
    pub label: String,
    pub yaw_rad: f32,
    pub pitch_rad: f32,
    pub distance: f32,
    pub target: Vec3,
    pub fov_y_rad: f32,
}

impl CameraPreset {
    pub fn from_degrees(
        id: impl Into<String>,
        label: impl Into<String>,
        yaw_deg: f32,
        pitch_deg: f32,
        distance: f32,
        target: [f32; 3],
        fov_deg: f32,
    ) -> Self {
        let yaw_deg = if yaw_deg.is_finite() {
            yaw_deg
        } else {
            DEFAULT_YAW_DEG
        };
        let pitch_deg = if pitch_deg.is_finite() {
            pitch_deg
        } else {
            DEFAULT_PITCH_DEG
        };
        let distance = if distance.is_finite() {
            distance
        } else {
            DEFAULT_DISTANCE
        };
        let target_vec = Vec3::from_array(target);
        let target = if target_vec.is_finite() {
            target_vec
        } else {
            Vec3::ZERO
        };
        let fov_deg = if fov_deg.is_finite() {
            fov_deg
        } else {
            DEFAULT_FOV_DEG
        };
        Self {
            id: id.into(),
            label: label.into(),
            yaw_rad: wrap_angle_rad(yaw_deg.to_radians()),
            pitch_rad: pitch_deg.clamp(MIN_PITCH_DEG, MAX_PITCH_DEG).to_radians(),
            distance: distance.clamp(MIN_DISTANCE, MAX_DISTANCE),
            target,
            fov_y_rad: fov_deg.clamp(MIN_FOV_DEG, MAX_FOV_DEG).to_radians(),
        }
    }

    pub fn from_model_preset(preset: &ModelCameraPreset) -> Self {
        Self::from_degrees(
            preset.id.clone(),
            preset.label.clone(),
            preset.yaw_deg,
            preset.pitch_deg,
            preset.distance,
            preset.target,
            preset.fov_deg.unwrap_or(DEFAULT_FOV_DEG),
        )
    }

    pub fn front() -> Self {
        Self::from_degrees("front", "正视", 0.0, 8.0, 3.0, [0.0; 3], DEFAULT_FOV_DEG)
    }

    pub fn three_quarter() -> Self {
        Self::from_degrees(
            "three_quarter",
            "3/4",
            DEFAULT_YAW_DEG,
            DEFAULT_PITCH_DEG,
            DEFAULT_DISTANCE,
            [0.0; 3],
            DEFAULT_FOV_DEG,
        )
    }

    pub fn top() -> Self {
        Self::from_degrees("top", "俯视", 0.0, 82.0, 3.2, [0.0; 3], DEFAULT_FOV_DEG)
    }

    pub fn side() -> Self {
        Self::from_degrees("side", "侧视", 90.0, 10.0, 3.0, [0.0; 3], DEFAULT_FOV_DEG)
    }

    /// Resolves built-in presets merged with optional plugin-declared presets (plugin wins on ID).
    pub fn list_for_spec(spec: Option<&DeviceModelSpec>) -> Vec<Self> {
        let mut presets = vec![
            Self::front(),
            Self::three_quarter(),
            Self::top(),
            Self::side(),
        ];
        if let Some(spec) = spec {
            for custom in &spec.presets {
                let converted = Self::from_model_preset(custom);
                if let Some(existing) = presets.iter_mut().find(|p| p.id == converted.id) {
                    *existing = converted;
                } else {
                    presets.push(converted);
                }
            }
        }
        presets
    }
}

/// Damped right-handed Y-up orbit camera (`+Z` front, matching glTF 2.0).
///
/// Clears `dirty` automatically once damped state converges to its goal so idle
/// viewports submit zero D3D11 frames.
#[derive(Debug, Clone)]
pub struct OrbitCamera {
    yaw_rad: f32,
    pitch_rad: f32,
    distance: f32,
    target: Vec3,
    fov_y_rad: f32,

    goal_yaw_rad: f32,
    goal_pitch_rad: f32,
    goal_distance: f32,
    goal_target: Vec3,
    goal_fov_y_rad: f32,

    default_preset: CameraPreset,
    dirty: bool,
}

impl Default for OrbitCamera {
    fn default() -> Self {
        Self::from_preset(CameraPreset::three_quarter())
    }
}

#[allow(dead_code)]
impl OrbitCamera {
    pub fn from_preset(preset: CameraPreset) -> Self {
        let preset = sanitize_preset(&preset);
        Self {
            yaw_rad: preset.yaw_rad,
            pitch_rad: preset.pitch_rad,
            distance: preset.distance,
            target: preset.target,
            fov_y_rad: preset.fov_y_rad,
            goal_yaw_rad: preset.yaw_rad,
            goal_pitch_rad: preset.pitch_rad,
            goal_distance: preset.distance,
            goal_target: preset.target,
            goal_fov_y_rad: preset.fov_y_rad,
            default_preset: preset,
            dirty: false,
        }
    }

    pub fn from_model_spec(spec: Option<&DeviceModelSpec>) -> Self {
        let default = spec
            .and_then(|s| s.default_camera.as_ref())
            .map(CameraPreset::from_model_preset)
            .unwrap_or_else(CameraPreset::three_quarter);
        Self::from_preset(default)
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn yaw_rad(&self) -> f32 {
        self.yaw_rad
    }

    pub fn pitch_rad(&self) -> f32 {
        self.pitch_rad
    }

    pub fn distance(&self) -> f32 {
        self.distance
    }

    pub fn target(&self) -> Vec3 {
        self.target
    }

    pub fn fov_y_rad(&self) -> f32 {
        self.fov_y_rad
    }

    pub fn default_preset(&self) -> &CameraPreset {
        &self.default_preset
    }

    pub fn eye_position(&self) -> Vec3 {
        let (sy, cy) = self.yaw_rad.sin_cos();
        let (sp, cp) = self.pitch_rad.sin_cos();
        self.target + Vec3::new(sy * cp, sp, cy * cp) * self.distance
    }

    pub fn pose(&self) -> CameraPose {
        CameraPose {
            eye: self.eye_position(),
            target: self.target,
            fov_y_rad: self.fov_y_rad,
        }
    }

    pub fn view_matrix(&self) -> Mat4 {
        self.pose().view_matrix()
    }

    pub fn proj_matrix(&self, aspect: f32) -> Mat4 {
        self.pose().proj_matrix(aspect)
    }

    pub fn vp_matrix(&self, aspect: f32) -> Mat4 {
        self.pose().vp_matrix(aspect)
    }

    /// Queues an incremental orbit rotation (radians) with pitch clamped to `[-85°, +85°]`.
    pub fn orbit_by(&mut self, delta_yaw_rad: f32, delta_pitch_rad: f32) {
        if !delta_yaw_rad.is_finite() || !delta_pitch_rad.is_finite() {
            return;
        }
        let next_yaw = self.goal_yaw_rad + delta_yaw_rad;
        let next_pitch = self.goal_pitch_rad + delta_pitch_rad;
        if !next_yaw.is_finite() || !next_pitch.is_finite() {
            return;
        }
        let min_p = MIN_PITCH_DEG.to_radians();
        let max_p = MAX_PITCH_DEG.to_radians();
        self.goal_yaw_rad = wrap_angle_rad(next_yaw);
        self.goal_pitch_rad = next_pitch.clamp(min_p, max_p);
        self.dirty = true;
    }

    /// Adjusts camera distance by multiplying `goal_distance` by `scale` (clamped).
    pub fn zoom_scale(&mut self, scale: f32) {
        if !scale.is_finite() || scale <= 0.0 {
            return;
        }
        self.goal_distance = (self.goal_distance * scale).clamp(MIN_DISTANCE, MAX_DISTANCE);
        self.dirty = true;
    }

    /// Convenience helper for scroll wheel ticks (`positive` zooms in, `negative` zooms out).
    pub fn zoom_wheel(&mut self, scroll_lines: f32) {
        if !scroll_lines.is_finite() || scroll_lines == 0.0 {
            return;
        }
        let factor = 0.88_f32.powf(scroll_lines.clamp(-8.0, 8.0));
        self.zoom_scale(factor);
    }

    /// Transitions smoothly toward `preset`.
    pub fn apply_preset(&mut self, preset: &CameraPreset) {
        let preset = sanitize_preset(preset);
        self.goal_yaw_rad = preset.yaw_rad;
        self.goal_pitch_rad = preset.pitch_rad;
        self.goal_distance = preset.distance;
        self.goal_target = preset.target;
        self.goal_fov_y_rad = preset.fov_y_rad;
        self.dirty = true;
    }

    /// Transitions smoothly toward a named preset (`front`, `three_quarter`, `top`, `side`, `reset`).
    pub fn apply_named_preset(&mut self, id: &str, custom_presets: &[CameraPreset]) -> bool {
        if id == "reset" {
            self.reset();
            return true;
        }
        if let Some(preset) = custom_presets.iter().find(|p| p.id == id) {
            self.apply_preset(preset);
            return true;
        }
        let built_in = match id {
            "front" => Some(CameraPreset::front()),
            "three_quarter" => Some(CameraPreset::three_quarter()),
            "top" => Some(CameraPreset::top()),
            "side" => Some(CameraPreset::side()),
            _ => None,
        };
        if let Some(preset) = built_in {
            self.apply_preset(&preset);
            true
        } else {
            false
        }
    }

    pub fn reset(&mut self) {
        let preset = self.default_preset.clone();
        self.apply_preset(&preset);
    }

    /// Immediately snaps current pose to goal and clears `dirty`.
    pub fn snap(&mut self) {
        self.yaw_rad = self.goal_yaw_rad;
        self.pitch_rad = self.goal_pitch_rad;
        self.distance = self.goal_distance;
        self.target = self.goal_target;
        self.fov_y_rad = self.goal_fov_y_rad;
        self.dirty = false;
    }

    /// Advances exponential damping by `dt_secs`. Returns `true` if the pose changed
    /// this step (or `dirty` remains `true` while still converging).
    pub fn step(&mut self, dt_secs: f32) -> bool {
        if !self.dirty {
            return false;
        }
        let dt = if dt_secs.is_finite() {
            dt_secs.clamp(0.0, 0.25)
        } else {
            0.0
        };
        let alpha = 1.0 - (-DAMPING_HZ * dt).exp();

        let dyaw = shortest_angle_delta(self.yaw_rad, self.goal_yaw_rad);
        let dpitch = self.goal_pitch_rad - self.pitch_rad;
        let ddist = self.goal_distance - self.distance;
        let dtarget = self.goal_target - self.target;
        let dfov = self.goal_fov_y_rad - self.fov_y_rad;

        if dyaw.abs() <= ANGLE_EPS
            && dpitch.abs() <= ANGLE_EPS
            && ddist.abs() <= DIST_EPS
            && dtarget.length() <= TARGET_EPS
            && dfov.abs() <= FOV_EPS
        {
            self.snap();
            return true;
        }

        self.yaw_rad = wrap_angle_rad(self.yaw_rad + dyaw * alpha);
        self.pitch_rad += dpitch * alpha;
        self.distance += ddist * alpha;
        self.target += dtarget * alpha;
        self.fov_y_rad += dfov * alpha;
        true
    }
}

fn sanitize_preset(preset: &CameraPreset) -> CameraPreset {
    let yaw_rad = if preset.yaw_rad.is_finite() {
        wrap_angle_rad(preset.yaw_rad)
    } else {
        wrap_angle_rad(DEFAULT_YAW_DEG.to_radians())
    };
    let pitch_rad = if preset.pitch_rad.is_finite() {
        preset
            .pitch_rad
            .clamp(MIN_PITCH_DEG.to_radians(), MAX_PITCH_DEG.to_radians())
    } else {
        DEFAULT_PITCH_DEG.to_radians()
    };
    let distance = if preset.distance.is_finite() {
        preset.distance.clamp(MIN_DISTANCE, MAX_DISTANCE)
    } else {
        DEFAULT_DISTANCE
    };
    let target = if preset.target.is_finite() {
        preset.target
    } else {
        Vec3::ZERO
    };
    let fov_y_rad = if preset.fov_y_rad.is_finite() {
        preset
            .fov_y_rad
            .clamp(MIN_FOV_DEG.to_radians(), MAX_FOV_DEG.to_radians())
    } else {
        DEFAULT_FOV_DEG.to_radians()
    };
    CameraPreset {
        id: preset.id.clone(),
        label: preset.label.clone(),
        yaw_rad,
        pitch_rad,
        distance,
        target,
        fov_y_rad,
    }
}

fn wrap_angle_rad(mut angle: f32) -> f32 {
    if !angle.is_finite() {
        return 0.0;
    }
    let pi = std::f32::consts::PI;
    let tau = std::f32::consts::TAU;
    angle = (angle + pi).rem_euclid(tau) - pi;
    angle
}

fn shortest_angle_delta(from: f32, to: f32) -> f32 {
    wrap_angle_rad(to - from)
}
