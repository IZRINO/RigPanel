-- Register this file in VS Code with luau-lsp.types.definitionFiles.

export type RigPanelEqBand = {
    frequency_hz: number,
    gain_cdb: number,
    q_centi: number,
}

export type RigPanelEqCurve = {
    bands: { RigPanelEqBand }, -- Ten bands.
    preamp_db: number,
}

export type RigPanelBattery = {
    percent: number, -- Integer 0..100.
    charging: boolean,
}

export type RigPanelCanonicalInputId = string

export type RigPanelPatchSelector =
    { kind: "profile", index: number }
    | { kind: "trigger", input: RigPanelCanonicalInputId, profile: number?, layer: number? }
    | { kind: "macro_slot", slot: number, profile: number? }
    | { kind: "band", index: number }
    | { kind: "stage", index: number }
    | { kind: "layer", index: number }

export type RigPanelDpiStage = {
    x: number,
    y: number,
}

export type RigPanelRapidTrigger = {
    enabled: boolean,
    continuous: boolean,
    press_um: number,
    release_um: number,
}

export type RigPanelTriggerBinding =
    { kind: "disabled" }
    | { kind: "passthrough" }
    | { kind: "input", input: RigPanelCanonicalInputId }
    | { kind: "macro_slot", slot: number }
    | { kind: "layer_momentary", layer: number }
    | { kind: "layer_toggle", layer: number }

export type RigPanelMacroTriggerMode =
    "once_on_press"
    | "hold_repeat"
    | "toggle_repeat"
    | "toggle_any_key"
    | "repeat_count"
    | "while_held"
    | "on_release"

export type RigPanelMouseButtonInput =
    "mouse_left"
    | "mouse_right"
    | "mouse_middle"
    | "mouse_back"
    | "mouse_forward"

export type RigPanelMacroHidAction =
    { op: "key_down", input: RigPanelCanonicalInputId }
    | { op: "key_up", input: RigPanelCanonicalInputId }
    | { op: "key_tap", input: RigPanelCanonicalInputId, hold_ms: number? }
    | { op: "mouse_down", input: RigPanelMouseButtonInput }
    | { op: "mouse_up", input: RigPanelMouseButtonInput }
    | { op: "mouse_click", input: RigPanelMouseButtonInput, hold_ms: number? }
    | { op: "mouse_move_rel", dx: number, dy: number }
    | { op: "mouse_wheel", delta_x: number?, delta_y: number? }
    | { op: "delay", ms: number }

export type RigPanelOnboardMacroIr = {
    ir_version: number,
    trigger_mode: RigPanelMacroTriggerMode,
    repeat_interval_ms: number?,
    repeat_count: number?,
    events: { RigPanelMacroHidAction },
}

-- 标准能力使用原键。专属键使用 `setting.<id>`，其中 id 来自本插件清单。
export type RigPanelSettingKey = string
-- 专属整数必须是清单约束内的 i32，档位使用稳定 ID。
export type RigPanelCustomSettingValue = boolean | number | string
-- 标准 audio.mic.gain 声明 half_decibel 时，读写数值使用整数刻度，每刻度 0.5 dB。
export type RigPanelSettingValue =
    RigPanelCustomSettingValue
    | RigPanelEqCurve
    | RigPanelDpiStage
    | RigPanelRapidTrigger
    | RigPanelTriggerBinding
    | RigPanelOnboardMacroIr
export type RigPanelValue = RigPanelSettingValue | RigPanelBattery
-- Integer 0..2^53-1 or opaque 8-byte little-endian u64.
export type RigPanelReadContext = number | buffer
export type RigPanelLogLevel = "trace" | "debug" | "info" | "warn" | "error"
export type RigPanelErrorCode =
    "constraint_violation"
    | "invalid_response"
    | "unsupported_capability"
    | "unsupported_firmware"
    | "unsupported_operation"
    | "unsafe_write"

export type RigPanelHidCollectionRole = "control" | "event_push" | "auxiliary"

export type RigPanelNamedHidHandle = {
    alias: string,
    role: RigPanelHidCollectionRole,
    read_only: boolean,
    query: (request: buffer, matches: (buffer) -> boolean) -> buffer,
    try_query: ((request: buffer, matches: (buffer) -> boolean) -> buffer?)?,
    send: (request: buffer) -> (),
}

export type RigPanelReportContext = {
    alias: string,
    role: "event_push",
    subdevice_slot: number,
    usb_vid: number,
    usb_pid: number,
    report_id: number,
}

export type RigPanelPushEvent =
    { type: "telemetry", kind: "battery", percent: number, charging: boolean }
    | { type: "telemetry", kind: "battery_percent", percent: number }
    | { type: "telemetry", kind: "charging", charging: boolean }
    | { type: "telemetry", kind: "power_saving", enabled: boolean }
    | { type: "telemetry", kind: "wireless_connected", connected: boolean, mode: string? }
    | { type: "telemetry", kind: "dpi_active", stage: number }
    | { type: "telemetry", kind: "polling_rate", hz: number }
    | { type: "telemetry", kind: "active_profile", index: number }
    | { type: "telemetry", kind: "socd", enabled: boolean }
    | { type: "vendor_input", input: RigPanelCanonicalInputId, pressed: boolean }

export type RigPanelProbeContext = {
    plugin_id: string,
    usb_vid: number,
    usb_pid: number,
    connection: string,
}

export type RigPanelLogicalDeviceId = {
    plugin_id: string,
    discriminator: string?,
}

export type RigPanelSubDeviceDescriptor = {
    slot: number,
    logical_device: RigPanelLogicalDeviceId,
    display_name: string,
    online: boolean?,
}

export type HidHandle = {
    --- The report ID is the first byte. `matches` only examines the input report.
    --- Queries send one output report.
    query: (request: buffer, matches: (buffer) -> boolean) -> buffer,
    --- Direct HID only. Nil proves a clean input wait timeout after the output
    --- completed. The same request may be retried once in this setting and phase.
    try_query: ((request: buffer, matches: (buffer) -> boolean) -> buffer?)?,
    --- Direct HID read callback metadata. Absent for snapshots and other calls.
    read_phase: ("batch" | "readback")?,
    --- During `write`, sends the next prechecked report in order.
    send: (request: buffer) -> (),
    --- Manifest v4 only. Opens a declared `[[hid_collections]]` alias with role enforcement.
    --- `event_push` handles are strictly read-only (`send`/`query` rejected).
    open: ((alias: string) -> RigPanelNamedHidHandle)?,
}

--- Direct HID only. The host enforces the delay before the next output.
--- Standard budget (Manifest v1–v3 and non-macro v4 capabilities): at most 32
--- frames, `after_ms` integer 0..50 ms, at most 500 ms total wait per plan.
--- Manifest v4 `macro.onboard` (`onboard` access): at most 64 frames,
--- `after_ms` integer 0..50 ms, at most 1200 ms total wait per plan.
export type RigPanelPlannedReport = buffer | { report: buffer, after_ms: number? }

export type RigPanelPlugin = {
    --- The firmware check falls back to `read` when omitted.
    inspect: ((hid: HidHandle) -> string)?,
    --- Requires declared firmware read access. Return a compatible version or nil.
    check_write_support: ((hid: HidHandle) -> string?)?,
    --- `selector` is nil for Manifest v1–v3 and non-indexed capabilities.
    read: (
        hid: HidHandle,
        key: RigPanelSettingKey,
        selector: RigPanelPatchSelector?
    ) -> (RigPanelValue, RigPanelReadContext?),
    --- v1/v2 必需。v3/v4 有任一可写声明时必需。`selector` is nil when unindexed.
    encode: ((
        key: RigPanelSettingKey,
        value: RigPanelSettingValue,
        context: RigPanelReadContext?,
        selector: RigPanelPatchSelector?
    ) -> { RigPanelPlannedReport })?,
    --- Optional. The host sends all prechecked reports in order when omitted.
    write: ((
        hid: HidHandle,
        key: RigPanelSettingKey,
        value: RigPanelSettingValue,
        frames: { buffer },
        selector: RigPanelPatchSelector?
    ) -> ())?,
    --- Manifest v4 optional. Pure single-transaction decoder invoked per `event_push` report.
    --- Runs with a fresh Luau state reset (no globals/upvalues survive across reports) and no HID I/O.
    on_report: ((
        ctx: RigPanelReportContext,
        report: buffer
    ) -> { RigPanelPushEvent }?)?,
    --- Manifest v4 optional. Read-only sub-device discovery for `MatchRole::Receiver`
    --- matches declaring `sub_device_probe = true`.
    sub_device_probe: ((
        hid: HidHandle,
        ctx: RigPanelProbeContext
    ) -> { RigPanelSubDeviceDescriptor })?,
}

declare rigpanel: {
    err: (code: RigPanelErrorCode) -> never,
    --- Writes a diagnostic message during offline checks and tests.
    log: (level: RigPanelLogLevel, message: string) -> (),
    dsp: {
        --- Five signed Q2.30 words in order b0, b1, b2, -a1, -a2.
        peaking_biquad_q2_30: (band: RigPanelEqBand, sample_rate_hz: number) -> { number },
    },
    --- The same permitted transport operations as the active callback handle.
    hid: HidHandle,
}
