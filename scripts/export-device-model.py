#!/usr/bin/env python3
"""Render, export, or validate device previews (RGBA WebP) and GLB v2 models for RigPanel plugins.

Uses Python standard library only. Rendering and GLB export invoke a
user-supplied Blender executable (via --blender, BLENDER_EXE, or PATH) in
background mode without modifying the input .blend file.
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tempfile
from typing import Any, Optional, Sequence


MAX_IMAGE_SIDE = 2048
MAX_IMAGE_PIXELS = 2 * 1024 * 1024
MAX_PREVIEW_KIB_LIMIT = 4096

DEFAULT_WIDTH = 960
DEFAULT_HEIGHT = 480
DEFAULT_MAX_PREVIEW_KIB = 128
DEFAULT_AZIMUTH_DEG = 35.0
DEFAULT_ELEVATION_DEG = 24.0
DEFAULT_MARGIN = 0.14
DEFAULT_SAMPLES = 48
DEFAULT_QUALITY_STEPS = (92, 86, 80, 74, 68, 60, 52, 44)

PREVIEW_FILENAME = "preview.webp"
META_FILENAME = "preview-meta.json"
GLB_FILENAME = "device.glb"
MODEL_META_FILENAME = "model-meta.json"
DEFAULT_MAX_GLB_KIB = 2048
MAX_GLB_KIB_LIMIT = 4096
DEFAULT_MAX_TRIANGLES = 80_000
MAX_TRIANGLES_LIMIT = 200_000
MAX_MODEL_VERTICES = 240_000
GLB_MAGIC = b"glTF"
GLB_VERSION = 2
GLB_CHUNK_JSON = 0x4E4F534A
GLB_CHUNK_BIN = 0x004E4942
ALLOWED_GLTF_EXTENSIONS = (
    "KHR_materials_emissive_strength",
    "KHR_mesh_quantization",
)
MODEL_ID_RE = re.compile(r"^[a-z0-9][a-z0-9._-]{0,79}$")
VERSION_RE = re.compile(r"^\d+\.\d+(?:\.\d+)?$")
DRIVE_PREFIX_RE = re.compile(r"^[A-Za-z]:[\\/]")
FILE_ATTRIBUTE_REPARSE_POINT = getattr(stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0x0400)


# Executed inside Blender via --python <temp-file> -- <config.json>.
BLENDER_SCRIPT = r"""
import json
import math
import os
import re
import sys

import bpy
from mathutils import Vector


def load_config():
    argv = sys.argv
    if "--" not in argv:
        raise RuntimeError("Missing JSON config path after '--'")
    cfg_path = argv[argv.index("--") + 1]
    with open(cfg_path, "r", encoding="utf-8") as handle:
        return json.load(handle)


def collect_mesh_bounds(scene):
    depsgraph = bpy.context.evaluated_depsgraph_get()
    corners = []
    mesh_count = 0
    for obj in scene.objects:
        if obj.type != "MESH" or obj.hide_render:
            continue
        eval_obj = obj.evaluated_get(depsgraph)
        mesh_count += 1
        for corner in eval_obj.bound_box:
            corners.append(eval_obj.matrix_world @ Vector(corner))
    if not corners:
        raise RuntimeError("No visible mesh objects found in .blend scene")
    mins = Vector((min(c.x for c in corners), min(c.y for c in corners), min(c.z for c in corners)))
    maxs = Vector((max(c.x for c in corners), max(c.y for c in corners), max(c.z for c in corners)))
    return corners, mins, maxs, mesh_count


def add_area_light(collection, name, location, target, energy, size, color):
    light_data = bpy.data.lights.new(name=name, type="AREA")
    light_data.energy = energy
    light_data.size = size
    light_data.color = color
    light_obj = bpy.data.objects.new(name=name, object_data=light_data)
    collection.objects.link(light_obj)
    light_obj.location = location
    direction = target - location
    light_obj.rotation_euler = direction.to_track_quat("-Z", "Y").to_euler()
    return light_obj


def fit_camera(cam_obj, corners, center, azimuth_deg, elevation_deg, width, height, margin):
    az = math.radians(azimuth_deg)
    el = math.radians(elevation_deg)
    view_dir = Vector((
        math.cos(el) * math.sin(az),
        -math.cos(el) * math.cos(az),
        math.sin(el),
    )).normalized()

    cam_obj.data.type = "PERSP"
    cam_obj.data.lens = 50.0
    cam_obj.data.sensor_width = 36.0
    cam_obj.data.sensor_fit = "HORIZONTAL"

    aspect = float(width) / float(height)
    fov_x = 2.0 * math.atan((cam_obj.data.sensor_width * 0.5) / cam_obj.data.lens)
    fov_y = 2.0 * math.atan(math.tan(fov_x * 0.5) / aspect)
    safe_tan_x = math.tan(fov_x * 0.5) * (1.0 - 2.0 * margin)
    safe_tan_y = math.tan(fov_y * 0.5) * (1.0 - 2.0 * margin)

    rot = (-view_dir).to_track_quat("-Z", "Y")
    cam_obj.rotation_euler = rot.to_euler()
    right = rot @ Vector((1.0, 0.0, 0.0))
    up = rot @ Vector((0.0, 1.0, 0.0))

    distance = 0.0
    for corner in corners:
        rel = corner - center
        x = abs(rel.dot(right))
        y = abs(rel.dot(up))
        z = rel.dot(view_dir)
        distance = max(distance, z + x / max(safe_tan_x, 1e-4), z + y / max(safe_tan_y, 1e-4))
    distance = max(distance * 1.04, 0.1)

    cam_obj.location = center + view_dir * distance
    cam_obj.data.clip_start = max(distance * 0.01, 0.001)
    cam_obj.data.clip_end = max(distance * 20.0, 100.0)
    return distance


def configure_color_management(scene):
    scene.display_settings.display_device = "sRGB"
    for candidate in ("AgX", "Filmic", "Standard"):
        try:
            scene.view_settings.view_transform = candidate
            break
        except TypeError:
            continue
    scene.view_settings.exposure = 0.0
    scene.view_settings.gamma = 1.0


def set_webp_settings(image_settings, lossless, quality):
    image_settings.file_format = "WEBP"
    image_settings.color_mode = "RGBA"
    if hasattr(image_settings, "quality"):
        image_settings.quality = 100 if lossless else int(quality)


def main():
    cfg = load_config()
    scene = bpy.context.scene
    width = int(cfg["width"])
    height = int(cfg["height"])
    max_bytes = int(cfg["max_bytes"])
    out_webp = cfg["out_webp"]
    out_png = cfg["temp_png"]
    result_json = cfg["result_json"]
    quality_steps = [int(q) for q in cfg["quality_steps"]]
    try_lossless = bool(cfg["lossless"])

    corners, mins, maxs, mesh_count = collect_mesh_bounds(scene)
    center = (mins + maxs) * 0.5
    span = max((maxs - mins).length, 0.1)

    studio_col = bpy.data.collections.new("RigPanelStudioPreview")
    scene.collection.children.link(studio_col)

    for obj in scene.objects:
        if obj.type == "LIGHT":
            obj.hide_render = True

    cam_data = bpy.data.cameras.new("RigPanelPreviewCamera")
    cam_obj = bpy.data.objects.new("RigPanelPreviewCamera", cam_data)
    studio_col.objects.link(cam_obj)
    scene.camera = cam_obj
    distance = fit_camera(
        cam_obj,
        corners,
        center,
        float(cfg["azimuth_deg"]),
        float(cfg["elevation_deg"]),
        width,
        height,
        float(cfg["margin"]),
    )

    # Neutral 3-point soft area lighting suited for both dark and light backdrops.
    add_area_light(
        studio_col,
        "RigPanelKey",
        center + Vector((-distance * 0.85, -distance * 0.9, distance * 0.95)),
        center,
        energy=12.0 * (span ** 2),
        size=span * 1.4,
        color=(1.0, 0.99, 0.97),
    )
    add_area_light(
        studio_col,
        "RigPanelFill",
        center + Vector((distance * 1.0, -distance * 0.65, distance * 0.55)),
        center,
        energy=5.0 * (span ** 2),
        size=span * 1.8,
        color=(0.94, 0.97, 1.0),
    )
    add_area_light(
        studio_col,
        "RigPanelRim",
        center + Vector((distance * 0.45, distance * 1.15, distance * 0.85)),
        center,
        energy=7.5 * (span ** 2),
        size=span * 1.2,
        color=(0.97, 0.98, 1.0),
    )

    # Transparent shadow catcher produces a soft contact shadow in alpha.
    bpy.ops.mesh.primitive_plane_add(
        size=span * 8.0,
        location=(center.x, center.y, mins.z - span * 0.002),
    )
    catcher = bpy.context.active_object
    catcher.name = "RigPanelShadowCatcher"
    for col in list(catcher.users_collection):
        col.objects.unlink(catcher)
    studio_col.objects.link(catcher)
    catcher.is_shadow_catcher = True

    scene.render.engine = "CYCLES"
    scene.cycles.device = "CPU"
    scene.cycles.samples = int(cfg["samples"])
    try:
        scene.cycles.use_denoising = True
    except (AttributeError, TypeError):
        pass
    scene.render.film_transparent = True
    scene.render.resolution_x = width
    scene.render.resolution_y = height
    scene.render.resolution_percentage = 100
    scene.render.use_file_extension = False
    configure_color_management(scene)

    # Render once to RGBA PNG, then encode candidate WebP files without re-tracing.
    scene.render.image_settings.file_format = "PNG"
    scene.render.image_settings.color_mode = "RGBA"
    scene.render.filepath = out_png
    bpy.ops.render.render(write_still=True)

    rendered = bpy.data.images.load(out_png)
    encode_scene = bpy.data.scenes.new("RigPanelEncodeScene")
    encode_scene.display_settings.display_device = "sRGB"
    encode_scene.view_settings.view_transform = "Raw"
    encode_scene.view_settings.look = "None"
    encode_scene.view_settings.exposure = 0.0
    encode_scene.view_settings.gamma = 1.0

    attempts = []
    if try_lossless:
        attempts.append(("lossless", 100))
    attempts.extend(("lossy", q) for q in quality_steps)

    chosen_mode = "lossy"
    chosen_quality = quality_steps[-1]
    for mode, quality in attempts:
        set_webp_settings(encode_scene.render.image_settings, mode == "lossless", quality)
        rendered.save_render(filepath=out_webp, scene=encode_scene)
        chosen_mode = mode
        chosen_quality = quality
        if os.path.getsize(out_webp) <= max_bytes:
            break

    raw_version = getattr(bpy.app, "version_string", "")
    token = raw_version.split()[0] if raw_version else ""
    version = token if re.match(r"^\d+\.\d+(?:\.\d+)?$", token) else None

    with open(result_json, "w", encoding="utf-8") as handle:
        json.dump(
            {
                "blender_version": version,
                "encoding": {"mode": chosen_mode, "quality": chosen_quality},
                "mesh_count": mesh_count,
            },
            handle,
        )


main()
"""


# Executed inside a separate clean Blender invocation so studio camera/lights
# and the transparent shadow catcher never contaminate device.glb.
BLENDER_GLB_SCRIPT = r"""
import json
import os
import re
import sys

import bpy


def load_config():
    argv = sys.argv
    if "--" not in argv:
        raise RuntimeError("Missing JSON config path after '--'")
    cfg_path = argv[argv.index("--") + 1]
    with open(cfg_path, "r", encoding="utf-8") as handle:
        return json.load(handle)


def main():
    cfg = load_config()
    out_glb = cfg["out_glb"]
    result_json = cfg["result_json"]
    export_tangents = bool(cfg.get("export_tangents", False))

    mesh_count = sum(1 for obj in bpy.context.scene.objects if obj.type == "MESH" and not obj.hide_render)
    if mesh_count == 0:
        raise RuntimeError("No visible mesh objects found in .blend scene")

    kwargs = {
        "filepath": out_glb,
        "export_format": "GLB",
        "export_draco_mesh_compression_enable": False,
        "export_apply": True,
        "export_yup": True,
        "export_texcoords": True,
        "export_normals": True,
        "export_tangents": export_tangents,
        "export_materials": "EXPORT",
        "export_image_format": "AUTO",
    }
    props = bpy.ops.export_scene.gltf.get_rna_type().properties
    if "use_visible" in props:
        kwargs["use_visible"] = True
    elif "use_renderable" in props:
        kwargs["use_renderable"] = True

    bpy.ops.export_scene.gltf(**kwargs)
    if not os.path.isfile(out_glb):
        raise RuntimeError("Blender glTF exporter did not produce device.glb")

    raw_version = getattr(bpy.app, "version_string", "")
    token = raw_version.split()[0] if raw_version else ""
    version = token if re.match(r"^\d+\.\d+(?:\.\d+)?$", token) else None

    with open(result_json, "w", encoding="utf-8") as handle:
        json.dump(
            {
                "blender_version": version,
                "mesh_count": mesh_count,
                "export_tangents": export_tangents,
            },
            handle,
        )


main()
"""


@dataclass(frozen=True)
class GlbInfo:
    size_bytes: int
    sha256: str
    triangles: int
    vertices: int
    primitives: int
    meshes: int
    nodes: int
    extensions_used: tuple[str, ...]
    extensions_required: tuple[str, ...]


@dataclass(frozen=True)
class WebPInfo:
    width: int
    height: int
    size_bytes: int
    sha256: str
    has_alpha: bool
    animated: bool
    bitstream: str
    has_vp8x: bool


def _is_link_or_reparse(info: os.stat_result) -> bool:
    return stat.S_ISLNK(info.st_mode) or bool(
        getattr(info, "st_file_attributes", 0) & FILE_ATTRIBUTE_REPARSE_POINT
    )


def reject_traversal(raw: str, label: str) -> Path:
    if not raw or "\x00" in raw:
        raise ValueError(f"{label} must be a non-empty path without NUL bytes")
    path = Path(raw)
    if ".." in path.parts:
        raise ValueError(f"{label} must not contain '..' path traversal components: {raw}")
    return path


def _check_existing_not_link(path: Path, label: str) -> Optional[os.stat_result]:
    try:
        info = path.lstat()
    except FileNotFoundError:
        return None
    if _is_link_or_reparse(info):
        raise ValueError(f"{label} cannot be a symlink or reparse point: {path}")
    return info


def require_regular_file(raw: str, label: str) -> Path:
    path = reject_traversal(raw, label)
    info = _check_existing_not_link(path, label)
    if info is None:
        raise ValueError(f"{label} does not exist: {path}")
    if not stat.S_ISREG(info.st_mode):
        raise ValueError(f"{label} must be a regular file: {path}")
    return path


def require_safe_dir(raw: str, label: str, create: bool = False) -> Path:
    path = reject_traversal(raw, label)
    info = _check_existing_not_link(path, label)
    if info is None:
        if not create:
            raise ValueError(f"{label} does not exist: {path}")
        # Walk existing prefixes relative to the given path root to avoid creating through a link.
        prefix = Path(path.parts[0])
        for part in path.parts[1:]:
            prefix = prefix / part
            _check_existing_not_link(prefix, label)
        path.mkdir(parents=True, exist_ok=True)
        info = _check_existing_not_link(path, label)
        if info is None:
            raise ValueError(f"Failed to create {label}: {path}")
    if not stat.S_ISDIR(info.st_mode):
        raise ValueError(f"{label} must be a directory: {path}")
    return path


def require_safe_output_child(out_dir: Path, filename: str) -> Path:
    if (
        not filename
        or filename in (".", "..")
        or "/" in filename
        or "\\" in filename
        or "\x00" in filename
    ):
        raise ValueError(f"Invalid output filename: {filename!r}")
    child = out_dir / filename
    info = _check_existing_not_link(child, f"output {filename}")
    if info is not None and not stat.S_ISREG(info.st_mode):
        raise ValueError(f"Output path exists and is not a regular file: {child}")
    if not child.resolve().is_relative_to(out_dir.resolve()):
        raise ValueError(f"Output path escapes output directory: {child}")
    return child


def atomic_write_bytes(out_dir: Path, filename: str, data: bytes) -> Path:
    dest = require_safe_output_child(out_dir, filename)
    fd, tmp_name = tempfile.mkstemp(prefix=f".{filename}.", dir=str(out_dir))
    tmp_path = Path(tmp_name)
    try:
        with os.fdopen(fd, "wb") as handle:
            handle.write(data)
        _check_existing_not_link(dest, f"output {filename}")
        os.replace(tmp_path, dest)
    except BaseException:
        try:
            tmp_path.unlink(missing_ok=True)
        except OSError:
            pass
        raise
    return dest


def resolve_blender(explicit: Optional[str]) -> Path:
    candidate = explicit or os.environ.get("BLENDER_EXE") or shutil.which("blender")
    if not candidate:
        raise ValueError(
            "Blender executable not found. Pass --blender <path>, set BLENDER_EXE, "
            "or add 'blender' to PATH."
        )
    return require_regular_file(candidate, "--blender")


def validate_dimensions(width: int, height: int, max_preview_kib: int) -> None:
    if not (1 <= width <= MAX_IMAGE_SIDE):
        raise ValueError(f"--preview-width must be in 1..{MAX_IMAGE_SIDE}, got {width}")
    if not (1 <= height <= MAX_IMAGE_SIDE):
        raise ValueError(f"--preview-height must be in 1..{MAX_IMAGE_SIDE}, got {height}")
    if width * height > MAX_IMAGE_PIXELS:
        raise ValueError(
            f"Preview pixel area {width}x{height} exceeds {MAX_IMAGE_PIXELS} pixels"
        )
    if not (1 <= max_preview_kib <= MAX_PREVIEW_KIB_LIMIT):
        raise ValueError(
            f"--max-preview-kib must be in 1..{MAX_PREVIEW_KIB_LIMIT}, got {max_preview_kib}"
        )


def validate_camera_params(azimuth_deg: float, elevation_deg: float, margin: float, samples: int) -> None:
    if not (-180.0 <= azimuth_deg <= 180.0):
        raise ValueError("--azimuth-deg must be in [-180, 180]")
    if not (-85.0 <= elevation_deg <= 85.0):
        raise ValueError("--elevation-deg must be in [-85, 85]")
    if not (0.05 <= margin <= 0.35):
        raise ValueError("--margin must be in [0.05, 0.35]")
    if not (1 <= samples <= 4096):
        raise ValueError("--samples must be in 1..4096")


def sanitize_model_id(raw: Optional[str]) -> Optional[str]:
    if raw is None:
        return None
    if ".." in raw or not MODEL_ID_RE.match(raw):
        raise ValueError(
            "--model-id must match ^[a-z0-9][a-z0-9._-]{0,79}$ without '..'"
        )
    return raw


def sanitize_blend_name(blend_path: Path) -> str:
    name = blend_path.name
    if (
        not name
        or "/" in name
        or "\\" in name
        or DRIVE_PREFIX_RE.match(name)
        or any(ord(ch) < 32 or ord(ch) == 127 for ch in name)
    ):
        raise ValueError("Invalid .blend filename")
    return name


def sanitize_blender_version(raw: Optional[str]) -> Optional[str]:
    if not isinstance(raw, str):
        return None
    token = raw.strip().split()[0] if raw.strip() else ""
    return token if VERSION_RE.match(token) else None


def _le32(data: bytes) -> int:
    return int.from_bytes(data, "little")


def _check_bounded_size(width: int, height: int) -> tuple[int, int]:
    if not (1 <= width <= MAX_IMAGE_SIDE and 1 <= height <= MAX_IMAGE_SIDE):
        raise ValueError(f"WebP dimensions out of range (1..{MAX_IMAGE_SIDE}): {width}x{height}")
    if width * height > MAX_IMAGE_PIXELS:
        raise ValueError(f"WebP pixel count exceeds {MAX_IMAGE_PIXELS}: {width}x{height}")
    return width, height


def validate_webp_bytes(
    data: bytes,
    expected_width: int,
    expected_height: int,
    max_bytes: int,
) -> WebPInfo:
    """Validate static RGBA WebP container, dimensions, alpha presence, and size cap.

    Matches RigPanel's Rust RIFF/WEBP header gate and adds an alpha-channel
    requirement. Pixel contents are not decompressed by stdlib Python, so
    preview-meta.json records alpha_validation as 'header'.
    """
    if not data:
        raise ValueError("WebP file is empty")
    if len(data) > max_bytes:
        raise ValueError(
            f"WebP size {len(data)} bytes exceeds budget {max_bytes} bytes"
        )
    if len(data) < 12 or data[:4] != b"RIFF" or data[8:12] != b"WEBP":
        raise ValueError("Not a valid RIFF/WEBP file")
    riff_size = _le32(data[4:8])
    if riff_size + 8 != len(data):
        raise ValueError("Corrupted RIFF length in WebP container")

    pos = 12
    first = True
    canvas: Optional[tuple[int, int]] = None
    frame: Optional[tuple[int, int]] = None
    vp8x_alpha = False
    has_alph_chunk = False
    vp8l_alpha = False
    bitstream: Optional[str] = None

    while pos < len(data):
        if pos + 8 > len(data):
            raise ValueError("Truncated chunk header in WebP container")
        kind = data[pos : pos + 4]
        chunk_len = _le32(data[pos + 4 : pos + 8])
        data_start = pos + 8
        data_end = data_start + chunk_len
        padded_end = data_end + (chunk_len % 2)
        if padded_end > len(data):
            raise ValueError(f"Truncated {kind!r} chunk in WebP container")
        payload = data[data_start:data_end]
        pos = padded_end

        if kind == b"VP8X":
            if not first:
                raise ValueError("Duplicate or misplaced VP8X chunk")
            if len(payload) != 10:
                raise ValueError("Invalid VP8X chunk length")
            flags = payload[0]
            if flags & 0x02:
                raise ValueError("Animated WebP images are not allowed")
            if (flags & 0xC3) != 0 or payload[1:4] != b"\x00\x00\x00":
                raise ValueError("Invalid reserved flags in VP8X header")
            vp8x_alpha = bool(flags & 0x10)
            width = _le32(payload[4:7] + b"\x00") + 1
            height = _le32(payload[7:10] + b"\x00") + 1
            canvas = _check_bounded_size(width, height)
        elif kind == b"ALPH":
            if first or canvas is None:
                raise ValueError("ALPH chunk requires preceding VP8X header")
            if not payload:
                raise ValueError("Empty ALPH chunk")
            has_alph_chunk = True
        elif kind == b"VP8 ":
            if frame is not None:
                raise ValueError("Multiple image frames are not allowed in static WebP")
            if len(payload) < 10 or (payload[0] & 1) != 0 or payload[3:6] != b"\x9d\x01\x2a":
                raise ValueError("Invalid VP8 keyframe header")
            width = int.from_bytes(payload[6:8], "little") & 0x3FFF
            height = int.from_bytes(payload[8:10], "little") & 0x3FFF
            size = _check_bounded_size(width, height)
            if canvas is not None and canvas != size:
                raise ValueError(f"WebP canvas {canvas} mismatches VP8 frame {size}")
            frame = size
            bitstream = "vp8_alpha"
        elif kind == b"VP8L":
            if frame is not None:
                raise ValueError("Multiple image frames are not allowed in static WebP")
            if len(payload) < 5 or payload[0] != 0x2F:
                raise ValueError("Invalid VP8L header")
            header = _le32(payload[1:5])
            if (header >> 29) != 0:
                raise ValueError("Unsupported VP8L version")
            width = (header & 0x3FFF) + 1
            height = ((header >> 14) & 0x3FFF) + 1
            vp8l_alpha = bool((header >> 28) & 1)
            size = _check_bounded_size(width, height)
            if canvas is not None and canvas != size:
                raise ValueError(f"WebP canvas {canvas} mismatches VP8L frame {size}")
            frame = size
            bitstream = "vp8l"
        elif kind in (b"ANIM", b"ANMF"):
            raise ValueError("Animated WebP images are not allowed")
        elif first:
            raise ValueError(f"Unexpected leading WebP chunk: {kind!r}")

        first = False

    if frame is None or bitstream is None:
        raise ValueError("WebP container has no image frame")
    if frame != (expected_width, expected_height):
        raise ValueError(
            f"WebP resolution {frame[0]}x{frame[1]} does not match required "
            f"{expected_width}x{expected_height}"
        )

    has_vp8x = canvas is not None
    if bitstream == "vp8l":
        if not vp8l_alpha:
            raise ValueError("WebP VP8L image is missing alpha channel")
        if has_vp8x and not vp8x_alpha:
            raise ValueError("WebP VP8X header does not declare alpha for VP8L alpha frame")
    else:
        if not (has_vp8x and vp8x_alpha and has_alph_chunk):
            raise ValueError("WebP VP8 image is missing transparent alpha channel (VP8X + ALPH)")

    return WebPInfo(
        width=frame[0],
        height=frame[1],
        size_bytes=len(data),
        sha256=hashlib.sha256(data).hexdigest(),
        has_alpha=True,
        animated=False,
        bitstream=bitstream,
        has_vp8x=has_vp8x,
    )


def build_preview_meta(
    info: WebPInfo,
    *,
    max_bytes: int,
    blend_name: Optional[str],
    model_id: Optional[str],
    encoding: dict[str, Any],
    camera: Optional[dict[str, float]],
    blender_version: Optional[str],
) -> dict[str, Any]:
    """Build strictly sanitized preview metadata with zero absolute local paths."""
    meta: dict[str, Any] = {
        "schema_version": 1,
        "asset": PREVIEW_FILENAME,
        "format": "webp",
        "width": info.width,
        "height": info.height,
        "size_bytes": info.size_bytes,
        "max_bytes": max_bytes,
        "sha256": info.sha256,
        "has_alpha": info.has_alpha,
        "alpha_validation": "header",
        "animated": info.animated,
        "bitstream": info.bitstream,
        "theme_compat": "transparent_rgba_contact_shadow",
        "encoding": encoding,
        "blender_version": sanitize_blender_version(blender_version),
    }
    if blend_name is not None:
        meta["blend_name"] = blend_name
    if model_id is not None:
        meta["model_id"] = model_id
    if camera is not None:
        meta["camera"] = camera
    return meta


def encode_meta_json(meta: dict[str, Any]) -> bytes:
    return (json.dumps(meta, indent=2, ensure_ascii=True) + "\n").encode("utf-8")


def validate_glb_limits(max_glb_kib: int, max_triangles: int) -> None:
    if not (1 <= max_glb_kib <= MAX_GLB_KIB_LIMIT):
        raise ValueError(
            f"--max-glb-kib must be in 1..{MAX_GLB_KIB_LIMIT}, got {max_glb_kib}"
        )
    if not (1 <= max_triangles <= MAX_TRIANGLES_LIMIT):
        raise ValueError(
            f"--max-triangles must be in 1..{MAX_TRIANGLES_LIMIT}, got {max_triangles}"
        )


def _reject_json_constant(token: str) -> Any:
    raise ValueError(f"Non-finite JSON constant not allowed in GLB metadata: {token}")


def _read_glb_chunk(data: bytes, offset: int) -> tuple[int, bytes, int]:
    if offset + 8 > len(data):
        raise ValueError("Truncated chunk header in GLB container")
    chunk_len = _le32(data[offset : offset + 4])
    chunk_type = _le32(data[offset + 4 : offset + 8])
    if chunk_len % 4 != 0:
        raise ValueError("Unaligned GLB chunk length")
    chunk_start = offset + 8
    chunk_end = chunk_start + chunk_len
    if chunk_end > len(data):
        raise ValueError("Truncated chunk payload in GLB container")
    return chunk_type, data[chunk_start:chunk_end], chunk_end


def _primitive_triangle_count(mode: int, count: int) -> int:
    if mode == 4:
        if count == 0 or count % 3 != 0:
            raise ValueError("TRIANGLES primitive count must be a positive multiple of 3")
        return count // 3
    if mode in (5, 6):
        return max(0, count - 2)
    if mode in (0, 1, 2, 3):
        return 0
    raise ValueError(f"Unsupported glTF primitive mode: {mode}")


def _require_non_negative_int(value: Any, label: str) -> int:
    if isinstance(value, bool) or not isinstance(value, int) or value < 0:
        raise ValueError(f"Invalid integer field {label} in GLB JSON")
    return value


def validate_glb_bytes(
    data: bytes,
    max_bytes: int,
    max_triangles: int,
    max_vertices: int = MAX_MODEL_VERTICES,
) -> GlbInfo:
    """Validate GLB v2 header, chunks, extension allowlist, embedded URIs, and geometry budget."""
    if not data:
        raise ValueError("GLB file is empty")
    if len(data) > max_bytes:
        raise ValueError(f"GLB size {len(data)} bytes exceeds budget {max_bytes} bytes")
    if len(data) < 12 or data[:4] != GLB_MAGIC:
        raise ValueError("Not a valid GLB v2 file")
    version = _le32(data[4:8])
    declared_len = _le32(data[8:12])
    if version != GLB_VERSION or declared_len != len(data):
        raise ValueError("Invalid GLB v2 version or declared length")

    json_type, json_chunk, next_offset = _read_glb_chunk(data, 12)
    if json_type != GLB_CHUNK_JSON or not json_chunk:
        raise ValueError("GLB first chunk must be non-empty JSON")

    bin_len = 0
    if next_offset < len(data):
        bin_type, bin_chunk, end_offset = _read_glb_chunk(data, next_offset)
        if bin_type != GLB_CHUNK_BIN or end_offset != len(data):
            raise ValueError("GLB allows only one optional BIN chunk after JSON")
        bin_len = len(bin_chunk)

    try:
        json_text = json_chunk.decode("utf-8").rstrip(" ")
        root = json.loads(json_text, parse_constant=_reject_json_constant)
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise ValueError(f"Corrupted GLB JSON chunk: {exc}") from exc
    if not isinstance(root, dict):
        raise ValueError("GLB JSON root must be an object")

    asset = root.get("asset")
    if not isinstance(asset, dict) or asset.get("version") != "2.0":
        raise ValueError("GLB asset.version must be '2.0'")

    ext_used: list[str] = []
    ext_required: list[str] = []
    for key, target in (("extensionsUsed", ext_used), ("extensionsRequired", ext_required)):
        raw_list = root.get(key)
        if raw_list is None:
            continue
        if not isinstance(raw_list, list):
            raise ValueError(f"GLB {key} must be an array")
        for item in raw_list:
            if not isinstance(item, str) or item not in ALLOWED_GLTF_EXTENSIONS:
                raise ValueError(f"Disallowed glTF extension in {key}: {item!r}")
            target.append(item)

    buffers = root.get("buffers") or []
    if not isinstance(buffers, list):
        raise ValueError("GLB buffers must be an array")
    buffer_lengths: list[int] = []
    for index, buf in enumerate(buffers):
        if not isinstance(buf, dict):
            raise ValueError("GLB buffer entry must be an object")
        if "uri" in buf:
            raise ValueError("GLB buffers must not contain external or data URIs")
        if index != 0:
            raise ValueError("GLB allows only buffer 0 backed by the embedded BIN chunk")
        byte_len = _require_non_negative_int(buf.get("byteLength"), "buffers[].byteLength")
        if byte_len > bin_len:
            raise ValueError("GLB buffer byteLength exceeds embedded BIN chunk")
        buffer_lengths.append(byte_len)

    buffer_views = root.get("bufferViews") or []
    if not isinstance(buffer_views, list):
        raise ValueError("GLB bufferViews must be an array")
    for view in buffer_views:
        if not isinstance(view, dict):
            raise ValueError("GLB bufferView entry must be an object")
        buf_idx = _require_non_negative_int(view.get("buffer"), "bufferViews[].buffer")
        if buf_idx >= len(buffer_lengths):
            raise ValueError("GLB bufferView references out-of-range buffer")
        byte_offset = _require_non_negative_int(view.get("byteOffset", 0), "bufferViews[].byteOffset")
        byte_length = _require_non_negative_int(view.get("byteLength"), "bufferViews[].byteLength")
        if byte_offset + byte_length > buffer_lengths[buf_idx]:
            raise ValueError("GLB bufferView exceeds buffer length")

    images = root.get("images") or []
    if not isinstance(images, list):
        raise ValueError("GLB images must be an array")
    for img in images:
        if not isinstance(img, dict):
            raise ValueError("GLB image entry must be an object")
        if "uri" in img:
            raise ValueError("GLB images must not contain external or data URIs")
        view_idx = _require_non_negative_int(img.get("bufferView"), "images[].bufferView")
        if view_idx >= len(buffer_views):
            raise ValueError("GLB image references out-of-range bufferView")

    accessors = root.get("accessors") or []
    if not isinstance(accessors, list):
        raise ValueError("GLB accessors must be an array")

    meshes = root.get("meshes") or []
    if not isinstance(meshes, list):
        raise ValueError("GLB meshes must be an array")

    total_vertices = 0
    total_triangles = 0
    primitive_count = 0
    for mesh in meshes:
        if not isinstance(mesh, dict):
            raise ValueError("GLB mesh entry must be an object")
        primitives = mesh.get("primitives") or []
        if not isinstance(primitives, list):
            raise ValueError("GLB mesh primitives must be an array")
        for prim in primitives:
            if not isinstance(prim, dict):
                raise ValueError("GLB primitive entry must be an object")
            prim_exts = prim.get("extensions")
            if isinstance(prim_exts, dict):
                for ext_name in prim_exts:
                    if ext_name not in ALLOWED_GLTF_EXTENSIONS:
                        raise ValueError(
                            f"Disallowed glTF extension on primitive: {ext_name!r}"
                        )
            attrs = prim.get("attributes")
            if not isinstance(attrs, dict) or "POSITION" not in attrs:
                raise ValueError("GLB primitive is missing POSITION attribute")
            pos_idx = _require_non_negative_int(attrs["POSITION"], "attributes.POSITION")
            if pos_idx >= len(accessors) or not isinstance(accessors[pos_idx], dict):
                raise ValueError("GLB POSITION accessor index out of range")
            pos_acc = accessors[pos_idx]
            if "sparse" in pos_acc:
                raise ValueError("Sparse GLB POSITION accessors are not allowed")
            if pos_acc.get("type") != "VEC3":
                raise ValueError("GLB POSITION accessor must have type VEC3")
            vertex_count = _require_non_negative_int(pos_acc.get("count"), "POSITION.count")
            if vertex_count == 0:
                raise ValueError("GLB primitive has zero vertices")
            total_vertices += vertex_count
            if total_vertices > max_vertices:
                raise ValueError(
                    f"GLB vertex count {total_vertices} exceeds limit {max_vertices}"
                )

            mode = _require_non_negative_int(prim.get("mode", 4), "primitive.mode")
            if "indices" in prim:
                idx_idx = _require_non_negative_int(prim["indices"], "primitive.indices")
                if idx_idx >= len(accessors) or not isinstance(accessors[idx_idx], dict):
                    raise ValueError("GLB indices accessor index out of range")
                idx_acc = accessors[idx_idx]
                if "sparse" in idx_acc:
                    raise ValueError("Sparse GLB index accessors are not allowed")
                if idx_acc.get("type") != "SCALAR":
                    raise ValueError("GLB indices accessor must have type SCALAR")
                elem_count = _require_non_negative_int(idx_acc.get("count"), "indices.count")
            else:
                elem_count = vertex_count
            total_triangles += _primitive_triangle_count(mode, elem_count)
            if total_triangles > max_triangles:
                raise ValueError(
                    f"GLB triangle count {total_triangles} exceeds limit {max_triangles}"
                )
            primitive_count += 1

    if primitive_count == 0 or total_vertices == 0:
        raise ValueError("GLB contains no valid mesh primitives")

    nodes = root.get("nodes") or []
    node_count = len(nodes) if isinstance(nodes, list) else 0

    return GlbInfo(
        size_bytes=len(data),
        sha256=hashlib.sha256(data).hexdigest(),
        triangles=total_triangles,
        vertices=total_vertices,
        primitives=primitive_count,
        meshes=len(meshes),
        nodes=node_count,
        extensions_used=tuple(ext_used),
        extensions_required=tuple(ext_required),
    )


def build_model_meta(
    info: GlbInfo,
    *,
    max_bytes: int,
    max_triangles: int,
    blend_name: Optional[str],
    model_id: Optional[str],
    blender_version: Optional[str],
) -> dict[str, Any]:
    """Build strictly sanitized GLB metadata with zero absolute local paths."""
    meta: dict[str, Any] = {
        "schema_version": 1,
        "asset": GLB_FILENAME,
        "format": "glb",
        "size_bytes": info.size_bytes,
        "max_bytes": max_bytes,
        "sha256": info.sha256,
        "triangles": info.triangles,
        "max_triangles": max_triangles,
        "vertices": info.vertices,
        "primitives": info.primitives,
        "meshes": info.meshes,
        "nodes": info.nodes,
        "extensions_used": list(info.extensions_used),
        "extensions_required": list(info.extensions_required),
        "blender_version": sanitize_blender_version(blender_version),
    }
    if blend_name is not None:
        meta["blend_name"] = blend_name
    if model_id is not None:
        meta["model_id"] = model_id
    return meta


def _render_preview_artifact(
    blender_exe: Path,
    blend_path: Path,
    work: Path,
    args: argparse.Namespace,
    max_bytes: int,
) -> tuple[bytes, WebPInfo, dict[str, Any]]:
    bpy_script = work / "render_preview.py"
    cfg_file = work / "preview_config.json"
    temp_png = work / "render.png"
    temp_webp = work / PREVIEW_FILENAME
    result_json = work / "preview_result.json"

    bpy_script.write_text(BLENDER_SCRIPT, encoding="utf-8")
    cfg_file.write_text(
        json.dumps(
            {
                "width": args.preview_width,
                "height": args.preview_height,
                "max_bytes": max_bytes,
                "out_webp": str(temp_webp),
                "temp_png": str(temp_png),
                "result_json": str(result_json),
                "azimuth_deg": args.azimuth_deg,
                "elevation_deg": args.elevation_deg,
                "margin": args.margin,
                "samples": args.samples,
                "lossless": bool(args.lossless),
                "quality_steps": list(DEFAULT_QUALITY_STEPS),
            }
        ),
        encoding="utf-8",
    )

    proc = subprocess.run(
        [
            str(blender_exe),
            "--background",
            "--factory-startup",
            str(blend_path),
            "--python-exit-code",
            "1",
            "--python",
            str(bpy_script),
            "--",
            str(cfg_file),
        ],
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"Blender export failed with exit code {proc.returncode}")
    if not temp_webp.is_file():
        raise RuntimeError("Blender completed without producing preview.webp")
    webp_bytes = temp_webp.read_bytes()
    info = validate_webp_bytes(
        webp_bytes, args.preview_width, args.preview_height, max_bytes
    )

    blender_version: Optional[str] = None
    encoding: dict[str, Any] = {"mode": "lossy", "quality": None}
    if result_json.is_file():
        result = json.loads(result_json.read_text(encoding="utf-8"))
        blender_version = result.get("blender_version")
        raw_enc = result.get("encoding")
        if isinstance(raw_enc, dict):
            mode = raw_enc.get("mode")
            quality = raw_enc.get("quality")
            if mode in ("lossy", "lossless"):
                encoding = {
                    "mode": mode,
                    "quality": quality if isinstance(quality, int) else None,
                }
    return webp_bytes, info, {"blender_version": blender_version, "encoding": encoding}


def _export_glb_artifact(
    blender_exe: Path,
    blend_path: Path,
    work: Path,
    args: argparse.Namespace,
    max_glb_bytes: int,
) -> tuple[bytes, GlbInfo, dict[str, Any]]:
    bpy_script = work / "export_glb.py"
    cfg_file = work / "glb_config.json"
    temp_glb = work / GLB_FILENAME
    result_json = work / "glb_result.json"

    bpy_script.write_text(BLENDER_GLB_SCRIPT, encoding="utf-8")
    cfg_file.write_text(
        json.dumps(
            {
                "out_glb": str(temp_glb),
                "result_json": str(result_json),
                "export_tangents": bool(args.export_tangents),
            }
        ),
        encoding="utf-8",
    )

    proc = subprocess.run(
        [
            str(blender_exe),
            "--background",
            "--factory-startup",
            str(blend_path),
            "--python-exit-code",
            "1",
            "--python",
            str(bpy_script),
            "--",
            str(cfg_file),
        ],
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"Blender GLB export failed with exit code {proc.returncode}")
    if not temp_glb.is_file():
        raise RuntimeError("Blender completed without producing device.glb")
    glb_bytes = temp_glb.read_bytes()
    info = validate_glb_bytes(glb_bytes, max_glb_bytes, args.max_triangles)

    blender_version: Optional[str] = None
    if result_json.is_file():
        result = json.loads(result_json.read_text(encoding="utf-8"))
        blender_version = result.get("blender_version")
    return glb_bytes, info, {"blender_version": blender_version}


def export_preview(args: argparse.Namespace) -> int:
    validate_dimensions(args.preview_width, args.preview_height, args.max_preview_kib)
    validate_camera_params(args.azimuth_deg, args.elevation_deg, args.margin, args.samples)
    validate_glb_limits(args.max_glb_kib, args.max_triangles)
    model_id = sanitize_model_id(args.model_id)
    max_bytes = args.max_preview_kib * 1024
    max_glb_bytes = args.max_glb_kib * 1024

    for flag, raw in (
        ("--blender", args.blender),
        ("--blend", args.blend),
        ("--out-dir", args.out_dir),
        ("--validate-webp", args.validate_webp),
        ("--validate-glb", args.validate_glb),
    ):
        if raw is not None:
            reject_traversal(raw, flag)

    if args.validate_webp is not None and args.validate_glb is not None:
        raise ValueError("Pass only one of --validate-webp or --validate-glb")

    if args.validate_webp is not None:
        webp_path = require_regular_file(args.validate_webp, "--validate-webp")
        data = webp_path.read_bytes()
        info = validate_webp_bytes(data, args.preview_width, args.preview_height, max_bytes)
        meta = build_preview_meta(
            info,
            max_bytes=max_bytes,
            blend_name=None,
            model_id=model_id,
            encoding={"mode": "external", "quality": None},
            camera=None,
            blender_version=None,
        )
        if args.out_dir is not None:
            out_dir = require_safe_dir(args.out_dir, "--out-dir", create=True)
            atomic_write_bytes(out_dir, META_FILENAME, encode_meta_json(meta))
        print(json.dumps(meta, ensure_ascii=True))
        return 0

    if args.validate_glb is not None:
        glb_path = require_regular_file(args.validate_glb, "--validate-glb")
        data = glb_path.read_bytes()
        info = validate_glb_bytes(data, max_glb_bytes, args.max_triangles)
        meta = build_model_meta(
            info,
            max_bytes=max_glb_bytes,
            max_triangles=args.max_triangles,
            blend_name=None,
            model_id=model_id,
            blender_version=None,
        )
        if args.out_dir is not None:
            out_dir = require_safe_dir(args.out_dir, "--out-dir", create=True)
            atomic_write_bytes(out_dir, MODEL_META_FILENAME, encode_meta_json(meta))
        print(json.dumps(meta, ensure_ascii=True))
        return 0

    if not args.blend:
        raise ValueError("--blend is required unless --validate-webp or --validate-glb is provided")
    if not args.out_dir:
        raise ValueError("--out-dir is required unless --validate-webp or --validate-glb is provided")

    blender_exe = resolve_blender(args.blender)
    blend_path = require_regular_file(args.blend, "--blend")
    if blend_path.suffix.lower() != ".blend":
        raise ValueError(f"--blend must point to a .blend file: {blend_path}")
    blend_name = sanitize_blend_name(blend_path)
    out_dir = require_safe_dir(args.out_dir, "--out-dir", create=True)

    want_preview = args.target in ("preview", "preview+glb")
    want_glb = args.target in ("glb", "preview+glb")

    with tempfile.TemporaryDirectory(prefix="rigpanel-export-") as temp_dir:
        work = Path(temp_dir)
        staged: list[tuple[str, bytes]] = []
        summary_lines: list[str] = []

        if want_preview:
            webp_bytes, webp_info, p_extra = _render_preview_artifact(
                blender_exe, blend_path, work, args, max_bytes
            )
            preview_meta = build_preview_meta(
                webp_info,
                max_bytes=max_bytes,
                blend_name=blend_name,
                model_id=model_id,
                encoding=p_extra["encoding"],
                camera={
                    "azimuth_deg": args.azimuth_deg,
                    "elevation_deg": args.elevation_deg,
                    "margin": args.margin,
                },
                blender_version=p_extra["blender_version"],
            )
            staged.append((PREVIEW_FILENAME, webp_bytes))
            staged.append((META_FILENAME, encode_meta_json(preview_meta)))
            summary_lines.append(
                f"{PREVIEW_FILENAME}: {webp_info.sha256} ({webp_info.size_bytes} bytes)"
            )

        if want_glb:
            glb_bytes, glb_info, g_extra = _export_glb_artifact(
                blender_exe, blend_path, work, args, max_glb_bytes
            )
            model_meta = build_model_meta(
                glb_info,
                max_bytes=max_glb_bytes,
                max_triangles=args.max_triangles,
                blend_name=blend_name,
                model_id=model_id,
                blender_version=g_extra["blender_version"],
            )
            staged.append((GLB_FILENAME, glb_bytes))
            staged.append((MODEL_META_FILENAME, encode_meta_json(model_meta)))
            summary_lines.append(
                f"{GLB_FILENAME}: {glb_info.sha256} ({glb_info.size_bytes} bytes, {glb_info.triangles} tris)"
            )

        for filename, payload in staged:
            atomic_write_bytes(out_dir, filename, payload)
        for line in summary_lines:
            print(line)
        return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description=(
            "Export a 3/4 studio transparent RGBA WebP device preview with soft contact "
            "shadow and sanitized preview-meta.json for RigPanel Manifest v3 plugins."
        )
    )
    parser.add_argument(
        "--blender",
        help="Path to the Blender executable (fallback: BLENDER_EXE env var, then PATH).",
    )
    parser.add_argument(
        "--blend",
        help="Input .blend source file (opened read-only; never modified or saved).",
    )
    parser.add_argument(
        "--out-dir",
        help="Output directory for preview.webp and sanitized preview-meta.json.",
    )
    parser.add_argument(
        "--validate-webp",
        help="Validate an existing WebP file without invoking Blender.",
    )
    parser.add_argument(
        "--validate-glb",
        help="Validate an existing GLB v2 file without invoking Blender.",
    )
    parser.add_argument(
        "--max-glb-kib",
        type=int,
        default=DEFAULT_MAX_GLB_KIB,
        help=f"Maximum GLB size in KiB (default: {DEFAULT_MAX_GLB_KIB}).",
    )
    parser.add_argument(
        "--max-triangles",
        type=int,
        default=DEFAULT_MAX_TRIANGLES,
        help=f"Maximum GLB triangle count (default: {DEFAULT_MAX_TRIANGLES}).",
    )
    parser.add_argument(
        "--export-tangents",
        action="store_true",
        help="Export vertex tangents when generating device.glb (default: disabled).",
    )
    parser.add_argument(
        "--preview-width",
        type=int,
        default=DEFAULT_WIDTH,
        help=f"Preview width in pixels (default: {DEFAULT_WIDTH}, max: {MAX_IMAGE_SIDE}).",
    )
    parser.add_argument(
        "--preview-height",
        type=int,
        default=DEFAULT_HEIGHT,
        help=f"Preview height in pixels (default: {DEFAULT_HEIGHT}, max: {MAX_IMAGE_SIDE}).",
    )
    parser.add_argument(
        "--max-preview-kib",
        type=int,
        default=DEFAULT_MAX_PREVIEW_KIB,
        help=f"Maximum WebP size in KiB (default: {DEFAULT_MAX_PREVIEW_KIB}).",
    )
    parser.add_argument(
        "--azimuth-deg",
        type=float,
        default=DEFAULT_AZIMUTH_DEG,
        help=f"Camera horizontal 3/4 angle in degrees (default: {DEFAULT_AZIMUTH_DEG}).",
    )
    parser.add_argument(
        "--elevation-deg",
        type=float,
        default=DEFAULT_ELEVATION_DEG,
        help=f"Camera elevation angle in degrees (default: {DEFAULT_ELEVATION_DEG}).",
    )
    parser.add_argument(
        "--margin",
        type=float,
        default=DEFAULT_MARGIN,
        help=f"Minimum frame safe margin per edge (default: {DEFAULT_MARGIN}).",
    )
    parser.add_argument(
        "--samples",
        type=int,
        default=DEFAULT_SAMPLES,
        help=f"Cycles CPU sample count (default: {DEFAULT_SAMPLES}).",
    )
    parser.add_argument(
        "--lossless",
        action="store_true",
        help="Attempt lossless WebP encoding before falling back to lossy quality steps.",
    )
    parser.add_argument(
        "--model-id",
        help="Optional sanitized slug stored in preview-meta.json (no paths).",
    )
    parser.add_argument(
        "--target",
        choices=("preview", "glb", "preview+glb"),
        default="preview",
        help="Export target: 'preview', 'glb', or 'preview+glb'.",
    )
    return parser


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        return export_preview(args)
    except (ValueError, RuntimeError, OSError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
