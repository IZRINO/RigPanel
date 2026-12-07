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

-- 标准能力使用原键。专属键使用 `setting.<id>`，其中 id 来自本插件清单。
export type RigPanelSettingKey = string
-- 专属整数必须是清单约束内的 i32，档位使用稳定 ID。
export type RigPanelCustomSettingValue = boolean | number | string
-- 标准 audio.mic.gain 声明 half_decibel 时，读写数值使用整数刻度，每刻度 0.5 dB。
export type RigPanelSettingValue = RigPanelCustomSettingValue | RigPanelEqCurve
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
}

--- Direct HID only. The host enforces the delay before the next output.
--- Each delay is an integer between 0 and 50 ms, with at most 500 ms per plan.
export type RigPanelPlannedReport = buffer | { report: buffer, after_ms: number? }

export type RigPanelPlugin = {
    --- The firmware check falls back to `read` when omitted.
    inspect: ((hid: HidHandle) -> string)?,
    --- Requires declared firmware read access. Return a compatible version or nil.
    check_write_support: ((hid: HidHandle) -> string?)?,
    read: (hid: HidHandle, key: RigPanelSettingKey) -> (RigPanelValue, RigPanelReadContext?),
    --- v1/v2 必需。v3 有任一可写声明时必需。
    encode: ((key: RigPanelSettingKey, value: RigPanelSettingValue, context: RigPanelReadContext?) -> { RigPanelPlannedReport })?,
    --- Optional. The host sends all prechecked reports in order when omitted.
    write: ((hid: HidHandle, key: RigPanelSettingKey, value: RigPanelSettingValue, frames: { buffer }) -> ())?,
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
