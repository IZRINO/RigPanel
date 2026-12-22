--!strict
-- =============================================================================
-- DRAFT / PROPOSAL — RigPanel Manifest v4 & Macro IR Type Definitions
-- =============================================================================
-- STATUS: Proposal only (P4 #46 / P6-C #49). NOT active in RigPanel 0.2.0.
-- DO NOT replace or modify `docs/rigpanel.d.luau` with this file until Manifest
-- v4 and Macro IR are formally implemented and calibrated against real hardware
-- protocol evidence (see docs/adr/0015-universal-peripheral-plugin-platform.md
-- and docs/adr/0016-decoupled-macro-ir-and-execution-backends.md).
-- =============================================================================

-- -----------------------------------------------------------------------------
-- 1. Canonical Input Ontology (Device-Independent & OS-Independent)
-- -----------------------------------------------------------------------------
-- Anchored to USB HID Usage Tables (Keyboard/Keypad 0x07, Button 0x09,
-- Generic Desktop 0x01, Consumer 0x0C) plus numbered device auxiliary inputs.
-- FORBIDDEN: Windows `VK_*` virtual-key codes, DirectInput codes, or vendor
-- proprietary scan codes MUST NEVER appear as canonical input identifiers.

export type StandardMouseInputId =
    "mouse_left"
    | "mouse_right"
    | "mouse_middle"
    | "mouse_back"
    | "mouse_forward"
    | "wheel_up"
    | "wheel_down"
    | "wheel_left"
    | "wheel_right"

-- Standard HID Keyboard/Keypad keys use canonical USB HID names (e.g., "KeyA",
-- "Digit1", "Enter", "Escape", "LeftCtrl", "F1"). Device-extended triggers use
-- canonical parameterized prefixes:
--   - "mouse_aux:<n>"      (MouseAux(n): extra mouse buttons, DPI/sniper keys)
--   - "device_aux:<n>"     (DeviceAux(n): vendor auxiliary keys / macro G-keys)
--   - "encoder_cw:<n>"     (EncoderCw(n): rotary encoder clockwise detent)
--   - "encoder_ccw:<n>"    (EncoderCcw(n): rotary encoder counter-clockwise)
--   - "encoder_press:<n>"  (EncoderPress(n): rotary encoder press)
export type CanonicalInputId = StandardMouseInputId | string

-- -----------------------------------------------------------------------------
-- 2. Strongly-Typed PatchSelector (Manifest v4 Evolution)
-- -----------------------------------------------------------------------------
-- Resolves the 0.2.0 restriction where `ExternalManifest::validate_patch`
-- unconditionally rejects `patch.selector.is_some()`. Capabilities in Manifest
-- v4 explicitly declare which selector kind(s) and bounds they accept.

export type PatchSelector =
    { kind: "profile", index: number }
    | { kind: "trigger", input: CanonicalInputId, profile: number?, layer: number? }
    | { kind: "macro_slot", slot: number, profile: number? }
    | { kind: "band", index: number }
    | { kind: "stage", index: number }
    | { kind: "layer", index: number }

-- -----------------------------------------------------------------------------
-- 3. Unified Macro IR (MacroProgram)
-- -----------------------------------------------------------------------------
-- Shared immutable, serializable pure-data representation produced by both:
--   (a) Visual ordinary macro editor in `rigpanel-desktop`
--   (b) User `*.macro.luau` scripts evaluated Compile-Once inside isolated
--       `rigpanel-worker.exe` (pure computation sandbox; zero `mlua` in
--       `rigpanel-platform` or `rigpanel-desktop`).
-- Executed at runtime by pure Rust event-driven `IrRuntime` (no `on_tick()`).

export type MacroTriggerMode =
    "once_on_press"
    | "hold_repeat"
    | "toggle_repeat"
    | "while_held"
    | "on_release"

export type ExecutionPreference =
    "onboard_only"
    | "prefer_onboard"
    | "device_control_only"
    | "host_fallback_allowed"

export type DeviceTargetMatcher = {
    logical_device_id: string?,
    plugin_id: string?,
    category: ("dac_amp" | "audio_box" | "mouse" | "keyboard")?,
}

export type MacroHidAction =
    { op: "key_down", input: CanonicalInputId }
    | { op: "key_up", input: CanonicalInputId }
    | { op: "key_tap", input: CanonicalInputId, hold_ms: number? }
    | { op: "mouse_down", input: StandardMouseInputId }
    | { op: "mouse_up", input: StandardMouseInputId }
    | { op: "mouse_click", input: StandardMouseInputId, hold_ms: number? }
    | { op: "mouse_move_rel", dx: number, dy: number }
    | { op: "mouse_wheel", delta_x: number?, delta_y: number? }
    | { op: "delay", ms: number }

export type MacroLayerAction =
    { op: "layer_momentary", layer: number }
    | { op: "layer_toggle", layer: number }
    | { op: "layer_set", layer: number }

export type MacroDeviceControlAction =
    {
        op: "device_patch",
        target: DeviceTargetMatcher,
        capability: string,
        selector: PatchSelector?,
        value: boolean | number | string | { delta: number },
    }
    | {
        op: "switch_profile",
        profile_id: string,
    }

export type MacroAction =
    MacroHidAction
    | MacroLayerAction
    | MacroDeviceControlAction

export type MacroRule = {
    id: string,
    name: string,
    trigger: CanonicalInputId,
    modifiers: { CanonicalInputId }?,
    layer: number?,
    trigger_mode: MacroTriggerMode,
    repeat_interval_ms: number?,
    preference: ExecutionPreference?,
    actions: { MacroAction },
}

export type MacroProgram = {
    ir_version: number, -- Draft v1
    name: string,
    description: string?,
    rules: { MacroRule },
}

-- Onboard-compilable subset handed to device plugins via `encode`.
-- Contains ONLY pure HID primitives validated against `[onboard_macro]` limits.
export type OnboardMacroIr = {
    ir_version: number,
    trigger_mode: MacroTriggerMode,
    repeat_interval_ms: number?,
    events: { MacroHidAction },
}

export type TriggerBindingValue =
    { kind: "disabled" }
    | { kind: "passthrough" }
    | { kind: "input", input: CanonicalInputId }
    | { kind: "macro_slot", slot: number }
    | { kind: "layer_momentary", layer: number }
    | { kind: "layer_toggle", layer: number }

-- -----------------------------------------------------------------------------
-- 4. Device Plugin v4 Extensions (Backwards-Compatible with 0.2.0)
-- -----------------------------------------------------------------------------
-- All hardware-dependent limits (chunk sizes, per-frame after_ms ceiling,
-- total write budget for onboard macros, and ReadbackRule variants such as
-- `normalized` or `slot_digest`) are PENDING calibration against the first
-- real mouse/keyboard hardware protocol evidence.

export type RigPanelReadbackRuleV4 =
    "exact"
    | "unavailable"
    | "normalized"   -- Draft: pending first real hardware evidence
    | "slot_digest"  -- Draft: pending first real hardware evidence

export type RigPanelPlannedReportV4 =
    buffer
    | {
        report: buffer,
        -- Delay after this report before next output.
        -- 0.2.0 caps at 0..=50 ms per report and <= 500 ms per plan;
        -- v4 plans tiered/chunked budgets for `GrantClass::Onboard` bulk writes
        -- pending first real hardware protocol evidence.
        after_ms: number?,
        chunk_index: number?,
    }

export type VendorInputEvent = {
    kind: "input_edge",
    input: CanonicalInputId, -- Non-standard vendor keys only (e.g. "mouse_aux:1")
    pressed: boolean,
    detents: number?,        -- Optional signed detent count for rotary encoders
}

export type TelemetryEvent = {
    kind: "telemetry",
    key: string,             -- e.g. "power.battery", "mouse.dpi.active"
    value: any,
}

export type ReportContextV4 = {
    collection_alias: string,
}

export type HidHandleV4 = {
    -- Standard 0.2.0 methods remain unchanged on the default collection.
    query: (request: buffer, matches: (buffer) -> boolean) -> buffer,
    try_query: ((request: buffer, matches: (buffer) -> boolean) -> buffer?)?,
    read_phase: ("batch" | "readback")?,
    send: (request: buffer) -> (),
    -- v4 multi-collection access (explicitly whitelisted non-exclusive TLCs only).
    open: ((alias: string) -> HidHandleV4)?,
}

export type RigPanelSettingValueV4 =
    boolean
    | number
    | string
    | OnboardMacroIr
    | TriggerBindingValue
    | { [string]: any }

export type RigPanelPluginV4 = {
    inspect: ((hid: HidHandleV4) -> string)?,
    check_write_support: ((hid: HidHandleV4) -> string?)?,
    -- v4 optional `selector` parameter (omitted/nil for non-indexed capabilities).
    read: (
        hid: HidHandleV4,
        key: string,
        selector: PatchSelector?
    ) -> (any, (number | buffer)?),
    -- v4 optional `selector` parameter and OnboardMacroIr / TriggerBindingValue support.
    encode: ((
        key: string,
        value: RigPanelSettingValueV4,
        context: (number | buffer)?,
        selector: PatchSelector?
    ) -> { RigPanelPlannedReportV4 })?,
    write: ((
        hid: HidHandleV4,
        key: string,
        value: RigPanelSettingValueV4,
        frames: { buffer },
        selector: PatchSelector?
    ) -> ())?,
    -- Optional asynchronous report decoder for whitelisted vendor control TLCs.
    -- MUST NEVER intercept or hijack standard USB HID mouse/keyboard hot paths.
    on_report: ((
        ctx: ReportContextV4,
        report: buffer
    ) -> { VendorInputEvent | TelemetryEvent }?)?,
}

-- -----------------------------------------------------------------------------
-- 5. User Macro Script Authoring Contract (`@rigpanel/macro` for *.macro.luau)
-- -----------------------------------------------------------------------------
-- Evaluated ONCE at load/save time inside isolated `rigpanel-worker.exe`
-- (`MacroCompiler`) with ZERO device handles, ZERO filesystem/network access,
-- and strict memory/time ceilings. Scripts return a pure `MacroProgram` value.

declare macro: {
    program: (spec: MacroProgram) -> MacroProgram,
    rule: (spec: MacroRule) -> MacroRule,
    input: (id: CanonicalInputId) -> CanonicalInputId,

    -- Pure HID primitives (eligible for OnboardFirmwareBackend or HostOSBackend)
    key_down: (input: CanonicalInputId) -> MacroHidAction,
    key_up: (input: CanonicalInputId) -> MacroHidAction,
    key_tap: (input: CanonicalInputId, hold_ms: number?) -> MacroHidAction,
    mouse_down: (input: StandardMouseInputId) -> MacroHidAction,
    mouse_up: (input: StandardMouseInputId) -> MacroHidAction,
    mouse_click: (input: StandardMouseInputId, hold_ms: number?) -> MacroHidAction,
    mouse_move_rel: (dx: number, dy: number) -> MacroHidAction,
    mouse_wheel: (delta_y: number, delta_x: number?) -> MacroHidAction,
    delay: (ms: number) -> MacroHidAction,

    -- Layer primitives
    layer_momentary: (layer: number) -> MacroLayerAction,
    layer_toggle: (layer: number) -> MacroLayerAction,
    layer_set: (layer: number) -> MacroLayerAction,

    -- Cross-device control primitives (routed to DeviceControlBackend, zero OS injection)
    device_patch: (spec: {
        target: DeviceTargetMatcher,
        capability: string,
        selector: PatchSelector?,
        value: boolean | number | string | { delta: number },
    }) -> MacroDeviceControlAction,
    switch_profile: (profile_id: string) -> MacroDeviceControlAction,
}
