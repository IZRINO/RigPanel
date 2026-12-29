--!strict
-- Offline model-level demo for ATK F1 EXTREME 2.0 (373B:11D8 / 373B:11E3).
-- Evidence: docs/research/atk-wireless-mouse-8k-dongle-h.md and
-- docs/research/atk-wireless-charging-s-dongle.md. Never write to live hardware
-- without explicit authorization and runtime (cid, mid) == (1, 7) verification.

local REPORT_ID = 0x08
local CMD_ONLINE = 0x03
local CMD_BATTERY = 0x04
local CMD_SET_EEPROM = 0x07
local CMD_GET_EEPROM = 0x08
local CMD_GET_CID_MID = 0x10
local CMD_GET_MOUSE_VERSION = 0x12

local EXPECTED_CID = 1
local EXPECTED_MID = 7

local ADDR_POLLING_RATE = 0
local ADDR_ACTIVE_DPI = 4
local ADDR_LOD = 10
local ADDR_DPI_STAGE_BASE = 12
local ADDR_DPI_STAGE_STRIDE = 4
local ADDR_DEBOUNCE = 169
local ADDR_MOTION_SYNC = 171
local ADDR_SENSOR_ANGLE = 189
local ADDR_MACRO_BASE = 0x0300
local MACRO_SLOT_STRIDE = 384
local MACRO_HEADER_LEN = 31
local MACRO_PAYLOAD_LEN = 383
local MACRO_CHUNK_LEN = 10
local MACRO_MAX_EVENTS = 70

-- Fixed 31-byte slot header observed in ATK HUB getMacro/setMacro:
-- [8, 2x8, 255x22].
local MACRO_HEADER: { number } = {
    8,
    2, 2, 2, 2, 2, 2, 2, 2,
    255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
}

-- Per-transaction target verification guard (LuauControl resets the VM per tx).
local verified_target = false

local RATE_TO_CODE: { [string]: number } = {
    ["125"] = 8,
    ["250"] = 4,
    ["500"] = 2,
    ["1000"] = 1,
    ["2000"] = 16,
    ["4000"] = 32,
    ["8000"] = 64,
}
local CODE_TO_RATE: { [number]: string } = {
    [8] = "125",
    [4] = "250",
    [2] = "500",
    [1] = "1000",
    [16] = "2000",
    [32] = "4000",
    [64] = "8000",
}

local LOD_TO_CODE: { [string]: number } = {
    ["0.7mm"] = 3,
    ["1mm"] = 1,
    ["2mm"] = 2,
}
local CODE_TO_LOD: { [number]: string } = {
    [3] = "0.7mm",
    [1] = "1mm",
    [2] = "2mm",
}

local DEBOUNCE_TO_MS: { [string]: number } = {
    ["0ms"] = 0,
    ["1ms"] = 1,
    ["2ms"] = 2,
    ["4ms"] = 4,
    ["8ms"] = 8,
    ["15ms"] = 15,
    ["20ms"] = 20,
}
local MS_TO_DEBOUNCE: { [number]: string } = {
    [0] = "0ms",
    [1] = "1ms",
    [2] = "2ms",
    [4] = "4ms",
    [8] = "8ms",
    [15] = "15ms",
    [20] = "20ms",
}

local KEY_ADDRS: { [string]: number } = {
    mouse_left = 96,
    mouse_right = 100,
    mouse_middle = 104,
    mouse_back = 108,
    mouse_forward = 112,
}
local MOUSE_INPUT_TO_MASK: { [string]: number } = {
    mouse_left = 1,
    mouse_right = 2,
    mouse_middle = 4,
    mouse_back = 8,
    mouse_forward = 16,
}
local MASK_TO_MOUSE_INPUT: { [number]: string } = {
    [1] = "mouse_left",
    [2] = "mouse_right",
    [4] = "mouse_middle",
    [8] = "mouse_back",
    [16] = "mouse_forward",
}

local KEY_INPUT_TO_USAGE: { [string]: number } = {
    KeyA = 0x04,
    KeyB = 0x05,
    KeyC = 0x06,
    KeyD = 0x07,
    KeyS = 0x16,
    KeyW = 0x1A,
    Space = 0x2C,
}
local USAGE_TO_KEY_INPUT: { [number]: string } = {
    [0x04] = "KeyA",
    [0x05] = "KeyB",
    [0x06] = "KeyC",
    [0x07] = "KeyD",
    [0x16] = "KeyS",
    [0x1A] = "KeyW",
    [0x2C] = "Space",
}

local function checksum85(bytes: buffer, len: number): number
    local total = 0
    for i = 0, len - 1 do
        total += buffer.readu8(bytes, i)
    end
    return (0x55 - total) % 256
end

local function make_frame(cmd: number, addr: number, data: { number }): buffer
    local len = #data
    if len > 10 then
        rigpanel.err("constraint_violation")
    end
    local frame = buffer.create(17)
    buffer.writeu8(frame, 0, REPORT_ID)
    buffer.writeu8(frame, 1, cmd)
    buffer.writeu8(frame, 2, 0)
    buffer.writeu8(frame, 3, bit32.rshift(addr, 8) % 256)
    buffer.writeu8(frame, 4, addr % 256)
    buffer.writeu8(frame, 5, len)
    for i = 1, len do
        buffer.writeu8(frame, 5 + i, data[i] % 256)
    end
    buffer.writeu8(frame, 16, checksum85(frame, 16))
    return frame
end

local function with_record_crc(bytes: { number }): { number }
    local sum = 0
    local out = table.clone(bytes)
    for i = 1, #bytes do
        sum += bytes[i]
    end
    out[#bytes + 1] = (0x55 - sum) % 256
    return out
end

local function check_record_crc(reply: buffer, start: number, len: number): ()
    local sum = 0
    for i = 0, len - 1 do
        sum += buffer.readu8(reply, start + i)
    end
    local expected = (0x55 - sum) % 256
    if buffer.readu8(reply, start + len) ~= expected then
        rigpanel.err("invalid_response")
    end
end

local function query_cmd(hid: HidHandle, cmd: number, addr: number, data: { number }): buffer
    local req = make_frame(cmd, addr, data)
    local reply = hid.query(req, function(buf: buffer): boolean
        return buffer.len(buf) == 17
            and buffer.readu8(buf, 0) == REPORT_ID
            and buffer.readu8(buf, 1) == cmd
    end)
    if buffer.readu8(reply, 2) ~= 0 or buffer.readu8(reply, 16) ~= checksum85(reply, 16) then
        rigpanel.err("invalid_response")
    end
    return reply
end

local function read_eeprom(hid: HidHandle, addr: number, len: number): buffer
    local reply = query_cmd(hid, CMD_GET_EEPROM, addr, { len })
    if buffer.readu8(reply, 5) < len then
        rigpanel.err("invalid_response")
    end
    return reply
end

local function read_eeprom_u8_checked(hid: HidHandle, addr: number): number
    local reply = read_eeprom(hid, addr, 2)
    check_record_crc(reply, 6, 1)
    return buffer.readu8(reply, 6)
end

local function read_firmware(hid: HidHandle): string
    local reply = query_cmd(hid, CMD_GET_MOUSE_VERSION, 0, {})
    local major = buffer.readu8(reply, 6)
    local minor = buffer.readu8(reply, 7)
    if major > 99 or minor > 99 then
        rigpanel.err("invalid_response")
    end
    return string.format("%d.%02d", major, minor)
end

local function verify_cid_mid(hid: HidHandle): ()
    local reply = query_cmd(hid, CMD_GET_CID_MID, 0, {})
    local cid = buffer.readu8(reply, 6)
    local mid = buffer.readu8(reply, 7)
    if cid ~= EXPECTED_CID or mid ~= EXPECTED_MID then
        rigpanel.err("unsupported_firmware")
    end
end

local function ensure_online_and_target(hid: HidHandle): ()
    if verified_target then
        return
    end
    local online = query_cmd(hid, CMD_ONLINE, 0, {})
    if buffer.readu8(online, 6) ~= 1 then
        rigpanel.err("invalid_response")
    end
    verify_cid_mid(hid)
    verified_target = true
end

local function encode_paw3950_axis(value: number): (number, number)
    if value % 1 ~= 0 then
        rigpanel.err("constraint_violation")
    end
    if value >= 10 and value <= 10000 and value % 10 == 0 then
        return math.floor(value / 10) - 1, 0
    elseif value >= 10050 and value <= 30000 and (value - 10050) % 50 == 0 then
        return math.floor((value - 10050) / 50), 2
    elseif value >= 30100 and value <= 42000 and value % 100 == 0 then
        return math.floor((value / 2 - 10050) / 50), 3
    end
    rigpanel.err("constraint_violation")
end

local function decode_paw3950_dpi(x_low: number, y_low: number, ex: number): RigPanelDpiStage
    local code_x = bit32.bor(x_low, bit32.lshift(bit32.band(bit32.rshift(ex, 2), 0x03), 8))
    local code_y = bit32.bor(y_low, bit32.lshift(bit32.band(bit32.rshift(ex, 6), 0x03), 8))
    local x_base = if bit32.band(ex, 0x02) ~= 0 then 50 * code_x + 10050 else 10 * (code_x + 1)
    local y_base = if bit32.band(ex, 0x20) ~= 0 then 50 * code_y + 10050 else 10 * (code_y + 1)
    local x = x_base * (if bit32.band(ex, 0x01) ~= 0 then 2 else 1)
    local y = y_base * (if bit32.band(ex, 0x10) ~= 0 then 2 else 1)
    if x < 10 or x > 42000 or y < 10 or y > 42000 then
        rigpanel.err("invalid_response")
    end
    return { x = x, y = y }
end

local function stage_addr(selector: RigPanelPatchSelector?): number
    if selector == nil or selector.kind ~= "stage" or selector.index < 0 or selector.index > 7 then
        rigpanel.err("constraint_violation")
    end
    return ADDR_DPI_STAGE_BASE + selector.index * ADDR_DPI_STAGE_STRIDE
end

local function trigger_addr(selector: RigPanelPatchSelector?): (string, number)
    if selector == nil or selector.kind ~= "trigger" then
        rigpanel.err("constraint_violation")
    end
    local addr = KEY_ADDRS[selector.input]
    if addr == nil then
        rigpanel.err("constraint_violation")
    end
    return selector.input, addr
end

local function macro_addr(selector: RigPanelPatchSelector?): number
    if selector == nil or selector.kind ~= "macro_slot" or selector.slot < 0 or selector.slot > 11 then
        rigpanel.err("constraint_violation")
    end
    return ADDR_MACRO_BASE + selector.slot * MACRO_SLOT_STRIDE
end

local function append_delay(out: { { kind: number, code: number, delay_ms: number } }, ms: number): ()
    if ms <= 0 then
        return
    end
    local last = out[#out]
    if last ~= nil then
        last.delay_ms += ms
    else
        -- ATK _e entries attach delay to a preceding action; kind 0x00 is not a pure delay.
        rigpanel.err("constraint_violation")
    end
end

local function normalize_macro_steps(ir: RigPanelOnboardMacroIr): { { kind: number, code: number, delay_ms: number } }
    local steps: { { kind: number, code: number, delay_ms: number } } = {}
    for _, ev in ipairs(ir.events) do
        if ev.op == "delay" then
            append_delay(steps, ev.ms)
        elseif ev.op == "key_down" or ev.op == "key_up" then
            local usage = KEY_INPUT_TO_USAGE[ev.input]
            if usage == nil then
                rigpanel.err("constraint_violation")
            end
            local flag = if ev.op == "key_down" then 0x81 else 0x41
            steps[#steps + 1] = { kind = flag, code = usage, delay_ms = 0 }
        elseif ev.op == "key_tap" then
            local usage = KEY_INPUT_TO_USAGE[ev.input]
            if usage == nil then
                rigpanel.err("constraint_violation")
            end
            steps[#steps + 1] = { kind = 0x81, code = usage, delay_ms = ev.hold_ms or 0 }
            steps[#steps + 1] = { kind = 0x41, code = usage, delay_ms = 0 }
        elseif ev.op == "mouse_down" or ev.op == "mouse_up" then
            local mask = MOUSE_INPUT_TO_MASK[ev.input]
            if mask == nil then
                rigpanel.err("constraint_violation")
            end
            local flag = if ev.op == "mouse_down" then 0x84 else 0x44
            steps[#steps + 1] = { kind = flag, code = mask, delay_ms = 0 }
        elseif ev.op == "mouse_click" then
            local mask = MOUSE_INPUT_TO_MASK[ev.input]
            if mask == nil then
                rigpanel.err("constraint_violation")
            end
            steps[#steps + 1] = { kind = 0x84, code = mask, delay_ms = ev.hold_ms or 0 }
            steps[#steps + 1] = { kind = 0x44, code = mask, delay_ms = 0 }
        else
            rigpanel.err("constraint_violation")
        end
    end
    if #steps == 0 or #steps > MACRO_MAX_EVENTS then
        rigpanel.err("constraint_violation")
    end
    return steps
end

local function read_macro_slot(hid: HidHandle, base: number): RigPanelOnboardMacroIr
    -- Read 31-byte fixed header + byte 31 macroCount (32 bytes total in 10/10/10/2 chunks).
    local hdr = buffer.create(MACRO_HEADER_LEN + 1)
    local hdr_offset = 0
    while hdr_offset < MACRO_HEADER_LEN + 1 do
        local chunk = math.min(MACRO_CHUNK_LEN, MACRO_HEADER_LEN + 1 - hdr_offset)
        local reply = read_eeprom(hid, base + hdr_offset, chunk)
        for i = 0, chunk - 1 do
            buffer.writeu8(hdr, hdr_offset + i, buffer.readu8(reply, 6 + i))
        end
        hdr_offset += chunk
    end
    for i = 1, MACRO_HEADER_LEN do
        if buffer.readu8(hdr, i - 1) ~= MACRO_HEADER[i] then
            rigpanel.err("invalid_response")
        end
    end
    local count = buffer.readu8(hdr, MACRO_HEADER_LEN)
    if count == 0 or count > MACRO_MAX_EVENTS then
        rigpanel.err("invalid_response")
    end
    -- Read count * 5-byte _e entries + 1 trailing (0x55 - sum([count, ...entries])) checksum.
    local entry_bytes = count * 5
    local tail_len = entry_bytes + 1
    local raw = buffer.create(tail_len)
    local offset = 0
    while offset < tail_len do
        local chunk = math.min(MACRO_CHUNK_LEN, tail_len - offset)
        local reply = read_eeprom(hid, base + MACRO_HEADER_LEN + 1 + offset, chunk)
        for i = 0, chunk - 1 do
            buffer.writeu8(raw, offset + i, buffer.readu8(reply, 6 + i))
        end
        offset += chunk
    end
    local sum = count
    for i = 0, entry_bytes - 1 do
        sum += buffer.readu8(raw, i)
    end
    if buffer.readu8(raw, entry_bytes) ~= (0x55 - sum) % 256 then
        rigpanel.err("invalid_response")
    end
    local events: { RigPanelMacroHidAction } = {}
    for i = 0, count - 1 do
        local pos = i * 5
        local kind = buffer.readu8(raw, pos)
        local code = buffer.readu8(raw, pos + 1)
        local val2 = buffer.readu8(raw, pos + 2)
        local delay_ms = buffer.readu8(raw, pos + 3) * 256 + buffer.readu8(raw, pos + 4)
        if val2 ~= 0 then
            rigpanel.err("invalid_response")
        end
        if kind == 0x81 then
            local input = USAGE_TO_KEY_INPUT[code]
            if input == nil then rigpanel.err("invalid_response") end
            events[#events + 1] = { op = "key_down", input = input }
        elseif kind == 0x41 then
            local input = USAGE_TO_KEY_INPUT[code]
            if input == nil then rigpanel.err("invalid_response") end
            events[#events + 1] = { op = "key_up", input = input }
        elseif kind == 0x84 then
            local input = MASK_TO_MOUSE_INPUT[code]
            if input == nil then rigpanel.err("invalid_response") end
            events[#events + 1] = { op = "mouse_down", input = input }
        elseif kind == 0x44 then
            local input = MASK_TO_MOUSE_INPUT[code]
            if input == nil then rigpanel.err("invalid_response") end
            events[#events + 1] = { op = "mouse_up", input = input }
        else
            rigpanel.err("invalid_response")
        end
        if delay_ms > 0 then
            events[#events + 1] = { op = "delay", ms = delay_ms }
        end
    end
    return {
        ir_version = 1,
        trigger_mode = "once_on_press",
        events = events,
    }
end

local function read(hid: HidHandle, key: RigPanelSettingKey, selector: RigPanelPatchSelector?): (RigPanelValue, RigPanelReadContext?)
    if key == "device.firmware_version" then
        return read_firmware(hid), nil
    elseif key == "power.battery" then
        ensure_online_and_target(hid)
        local reply = query_cmd(hid, CMD_BATTERY, 0, {})
        local percent = buffer.readu8(reply, 6)
        local charge = buffer.readu8(reply, 7)
        if percent > 100 or charge > 1 then
            rigpanel.err("invalid_response")
        end
        return { percent = percent, charging = charge == 1 }, nil
    elseif key == "mouse.dpi.active" then
        ensure_online_and_target(hid)
        local raw = read_eeprom_u8_checked(hid, ADDR_ACTIVE_DPI)
        if raw > 7 then
            rigpanel.err("invalid_response")
        end
        return raw + 1, nil
    elseif key == "mouse.dpi.stage" then
        local addr = stage_addr(selector)
        ensure_online_and_target(hid)
        local reply = read_eeprom(hid, addr, 4)
        check_record_crc(reply, 6, 3)
        return decode_paw3950_dpi(
            buffer.readu8(reply, 6),
            buffer.readu8(reply, 7),
            buffer.readu8(reply, 8)
        ), nil
    elseif key == "mouse.polling_rate" then
        ensure_online_and_target(hid)
        local code = read_eeprom_u8_checked(hid, ADDR_POLLING_RATE)
        local rate = CODE_TO_RATE[code]
        if rate == nil then
            rigpanel.err("invalid_response")
        end
        return rate, nil
    elseif key == "mouse.lod" then
        ensure_online_and_target(hid)
        local code = read_eeprom_u8_checked(hid, ADDR_LOD)
        local lod = CODE_TO_LOD[code]
        if lod == nil then
            rigpanel.err("invalid_response")
        end
        return lod, nil
    elseif key == "mouse.debounce" then
        ensure_online_and_target(hid)
        local ms = read_eeprom_u8_checked(hid, ADDR_DEBOUNCE)
        local label = MS_TO_DEBOUNCE[ms]
        if label == nil then
            rigpanel.err("invalid_response")
        end
        return label, nil
    elseif key == "mouse.sensor_angle" then
        ensure_online_and_target(hid)
        local reply = read_eeprom(hid, ADDR_SENSOR_ANGLE, 4)
        check_record_crc(reply, 6, 1)
        check_record_crc(reply, 8, 1)
        local raw = buffer.readu8(reply, 6)
        local enabled = buffer.readu8(reply, 8)
        local angle = if raw > 30 then raw - 256 else raw
        if angle < -30 or angle > 30 or enabled > 1 then
            rigpanel.err("invalid_response")
        end
        local expected_enabled = if angle ~= 0 then 1 else 0
        if enabled ~= expected_enabled then
            rigpanel.err("invalid_response")
        end
        return angle, nil
    elseif key == "mouse.motion_sync" then
        ensure_online_and_target(hid)
        local raw = read_eeprom_u8_checked(hid, ADDR_MOTION_SYNC)
        if raw > 1 then
            rigpanel.err("invalid_response")
        end
        return raw == 1, nil
    elseif key == "mouse.remap" then
        local input_name, addr = trigger_addr(selector)
        ensure_online_and_target(hid)
        local reply = read_eeprom(hid, addr, 4)
        check_record_crc(reply, 6, 3)
        local class = buffer.readu8(reply, 6)
        local val1 = buffer.readu8(reply, 7)
        local val2 = buffer.readu8(reply, 8)
        if class == 0 then
            return { kind = "disabled" }, nil
        elseif class == 1 then
            local target = MASK_TO_MOUSE_INPUT[val1]
            if target == nil then
                rigpanel.err("invalid_response")
            end
            if target == input_name then
                return { kind = "passthrough" }, nil
            end
            return { kind = "input", input = target }, nil
        -- Demo maps macro slots exclusively to hold_repeat (val2 = 254);
        -- reject unmodeled 253/255/N repeat modes rather than silently clobbering them.
        elseif class == 6 and val1 <= 11 and val2 == 254 then
            return { kind = "macro_slot", slot = val1 }, nil
        end
        rigpanel.err("invalid_response")
    elseif key == "macro.onboard" then
        local addr = macro_addr(selector)
        ensure_online_and_target(hid)
        return read_macro_slot(hid, addr), nil
    end
    rigpanel.err("unsupported_capability")
end

local function encode(
    key: RigPanelSettingKey,
    value: RigPanelSettingValue,
    _context: RigPanelReadContext?,
    selector: RigPanelPatchSelector?
): { RigPanelPlannedReport }
    if key == "mouse.dpi.active" then
        if type(value) ~= "number" or value < 1 or value > 8 or value % 1 ~= 0 then
            rigpanel.err("constraint_violation")
        end
        return { make_frame(CMD_SET_EEPROM, ADDR_ACTIVE_DPI, with_record_crc({ value - 1 })) }
    elseif key == "mouse.dpi.stage" then
        local addr = stage_addr(selector)
        if type(value) ~= "table" then
            rigpanel.err("constraint_violation")
        end
        local stage = value :: RigPanelDpiStage
        local code_x, flags_x = encode_paw3950_axis(stage.x)
        local code_y, flags_y = encode_paw3950_axis(stage.y)
        local dpi_ex = bit32.bor(
            bit32.lshift(bit32.band(bit32.rshift(code_y, 8), 0x03), 6),
            bit32.lshift(bit32.band(bit32.rshift(code_x, 8), 0x03), 2),
            flags_x,
            bit32.lshift(flags_y, 4)
        )
        return {
            make_frame(
                CMD_SET_EEPROM,
                addr,
                with_record_crc({ code_x % 256, code_y % 256, dpi_ex })
            ),
        }
    elseif key == "mouse.polling_rate" then
        local code = if type(value) == "string" then RATE_TO_CODE[value] else nil
        if code == nil then
            rigpanel.err("constraint_violation")
        end
        return { make_frame(CMD_SET_EEPROM, ADDR_POLLING_RATE, with_record_crc({ code })) }
    elseif key == "mouse.lod" then
        local code = if type(value) == "string" then LOD_TO_CODE[value] else nil
        if code == nil then
            rigpanel.err("constraint_violation")
        end
        return { make_frame(CMD_SET_EEPROM, ADDR_LOD, with_record_crc({ code })) }
    elseif key == "mouse.debounce" then
        local ms = if type(value) == "string" then DEBOUNCE_TO_MS[value] else nil
        if ms == nil then
            rigpanel.err("constraint_violation")
        end
        return { make_frame(CMD_SET_EEPROM, ADDR_DEBOUNCE, with_record_crc({ ms })) }
    elseif key == "mouse.sensor_angle" then
        if type(value) ~= "number" or value < -30 or value > 30 or value % 1 ~= 0 then
            rigpanel.err("constraint_violation")
        end
        local byte = if value < 0 then value + 256 else value
        local angle_switch = if value ~= 0 then 1 else 0
        return {
            make_frame(
                CMD_SET_EEPROM,
                ADDR_SENSOR_ANGLE,
                { byte, (0x55 - byte) % 256, angle_switch, (0x55 - angle_switch) % 256 }
            ),
        }
    elseif key == "mouse.motion_sync" then
        if type(value) ~= "boolean" then
            rigpanel.err("constraint_violation")
        end
        return {
            make_frame(CMD_SET_EEPROM, ADDR_MOTION_SYNC, with_record_crc({ if value then 1 else 0 })),
        }
    elseif key == "mouse.remap" then
        local input_name, addr = trigger_addr(selector)
        if type(value) ~= "table" then
            rigpanel.err("constraint_violation")
        end
        local binding = value :: RigPanelTriggerBinding
        if binding.kind == "disabled" then
            return { make_frame(CMD_SET_EEPROM, addr, with_record_crc({ 0, 0, 0 })) }
        elseif binding.kind == "passthrough" then
            local mask = MOUSE_INPUT_TO_MASK[input_name]
            return { make_frame(CMD_SET_EEPROM, addr, with_record_crc({ 1, mask, 0 })) }
        elseif binding.kind == "input" then
            if binding.input == input_name then
                rigpanel.err("constraint_violation")
            end
            local mask = MOUSE_INPUT_TO_MASK[binding.input]
            if mask == nil then
                rigpanel.err("constraint_violation")
            end
            return { make_frame(CMD_SET_EEPROM, addr, with_record_crc({ 1, mask, 0 })) }
        elseif binding.kind == "macro_slot" then
            if binding.slot < 0 or binding.slot > 11 then
                rigpanel.err("constraint_violation")
            end
            return { make_frame(CMD_SET_EEPROM, addr, with_record_crc({ 6, binding.slot, 254 })) }
        end
        rigpanel.err("constraint_violation")
    elseif key == "macro.onboard" then
        local base = macro_addr(selector)
        if type(value) ~= "table" then
            rigpanel.err("constraint_violation")
        end
        local ir = value :: RigPanelOnboardMacroIr
        if ir.trigger_mode ~= "once_on_press" then
            rigpanel.err("constraint_violation")
        end
        local steps = normalize_macro_steps(ir)
        local payload = table.create(MACRO_PAYLOAD_LEN, 0)
        for i = 1, MACRO_HEADER_LEN do
            payload[i] = MACRO_HEADER[i]
        end
        payload[MACRO_HEADER_LEN + 1] = #steps
        local sum = #steps
        for i, step in ipairs(steps) do
            if step.delay_ms < 0 or step.delay_ms > 65535 then
                rigpanel.err("constraint_violation")
            end
            local delay_hi = bit32.rshift(step.delay_ms, 8) % 256
            local delay_lo = step.delay_ms % 256
            local pos = MACRO_HEADER_LEN + 1 + (i - 1) * 5
            payload[pos + 1] = step.kind
            payload[pos + 2] = step.code
            payload[pos + 3] = 0
            payload[pos + 4] = delay_hi
            payload[pos + 5] = delay_lo
            sum += step.kind + step.code + 0 + delay_hi + delay_lo
        end
        payload[MACRO_HEADER_LEN + 1 + #steps * 5 + 1] = (0x55 - sum) % 256

        -- 383 B / 10 B = 39 frames (38 full chunks + 1 trailing 3-byte chunk).
        local frames: { RigPanelPlannedReport } = {}
        local offset = 0
        while offset < MACRO_PAYLOAD_LEN do
            local chunk_len = math.min(MACRO_CHUNK_LEN, MACRO_PAYLOAD_LEN - offset)
            local chunk = table.create(chunk_len, 0)
            for i = 1, chunk_len do
                chunk[i] = payload[offset + i]
            end
            frames[#frames + 1] = {
                report = make_frame(CMD_SET_EEPROM, base + offset, chunk),
                after_ms = 0,
            }
            offset += chunk_len
        end
        return frames
    end
    rigpanel.err("unsupported_capability")
end

return {
    inspect = read_firmware,
    check_write_support = function(hid: HidHandle): string?
        ensure_online_and_target(hid)
        local version = read_firmware(hid)
        return if version == "3.00" then version else nil
    end,
    read = read,
    encode = encode,
}
