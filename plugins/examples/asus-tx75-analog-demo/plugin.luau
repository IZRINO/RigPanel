--!strict
-- Offline model-level demo for ASUS TX75 Analog Gaming Keyboard (0B05:1D6A / 0B05:1D68).
-- Evidence: docs/research/asus-tx75-analog.md (Gear Link 1.00.20 static WebHID analysis).
-- Unverified PID 0B05:1D69 is excluded. Never write to live hardware without explicit
-- authorization and verified firmware keycode table extraction.

local REPORT_ID = 0x02
local INPUT_BYTES = 64
local OUTPUT_BYTES = 65

local CMD_INFO = 0x12
local CMD_GET = 0x25
local CMD_PROFILE = 0x50
local CMD_SET = 0x51

local KEY_BASIC_INFO = 0x00
local KEY_CURRENT_POWER = 0x01
local KEY_POLLING_RATE_GET = 0x15

local KEY_RT_SOCD_STATE = 0x01
local KEY_KEY_BINDING = 0x0D
local KEY_ACTUATION_GLOBAL_V2 = 0xA5
local KEY_RT_PER_KEY_V2 = 0xA6
local KEY_DEAD_ZONE_GLOBAL_V2 = 0xAA

local KEY_PROFILE_SWITCH = 0x00
local KEY_PROFILE_SAVE = 0x55
local KEY_KEY_BINDING_SET = 0x20
local KEY_POLLING_RATE_SET = 0x31
local KEY_ACTUATION_GLOBAL_SET = 0x50
local KEY_RT_PER_KEY_SET = 0x54
local KEY_SOCD_SET = 0x57
local KEY_DEAD_ZONE_GLOBAL_SET = 0x58

local ERR_BYTE0 = 0xFF
local ERR_BYTE1 = 0xAA

local SUPPORTED_DEMO_VERSION = "1.00.00.20"

-- Offline demo-only surrogate 16-bit internal firmware keycodes for trigger
-- translation. Do not replace with OS virtual-key identifiers; live hardware
-- use requires extracting the exact firmware Qe table entries first.
local INPUT_TO_KEYCODE: { [string]: number } = {
    KeyW = 0x1001,
    KeyA = 0x1002,
    KeyS = 0x1003,
    KeyD = 0x1004,
    Space = 0x1005,
    ["encoder_press:0"] = 0x1006,
}
local KEYCODE_TO_INPUT: { [number]: string } = {
    [0x1001] = "KeyW",
    [0x1002] = "KeyA",
    [0x1003] = "KeyS",
    [0x1004] = "KeyD",
    [0x1005] = "Space",
    [0x1006] = "encoder_press:0",
}

local RATE_TO_CODE: { [string]: number } = {
    ["1000"] = 3,
    ["8000"] = 6,
}
local CODE_TO_RATE: { [number]: string } = {
    [3] = "1000",
    [6] = "8000",
}

local function read_u16_le(buf: buffer, offset: number): number
    return buffer.readu8(buf, offset) + buffer.readu8(buf, offset + 1) * 256
end

local function make_cmd(cmd: number, key: number, index: number, payload: { number }): buffer
    if index < 0 or index > 0xFFFF or #payload > OUTPUT_BYTES - 5 then
        rigpanel.err("constraint_violation")
    end
    -- Exact 65 B output report: Report ID 0x02 followed by 64 B command payload.
    local frame = buffer.create(OUTPUT_BYTES)
    buffer.writeu8(frame, 0, REPORT_ID)
    buffer.writeu8(frame, 1, cmd)
    buffer.writeu8(frame, 2, key)
    buffer.writeu8(frame, 3, index % 256)
    buffer.writeu8(frame, 4, bit32.rshift(index, 8) % 256)
    for i = 1, #payload do
        buffer.writeu8(frame, 4 + i, payload[i] % 256)
    end
    return frame
end

local function save_current_profile(): buffer
    return make_cmd(CMD_PROFILE, KEY_PROFILE_SAVE, 0, {})
end

local function is_error_frame(buf: buffer): boolean
    return buffer.readu8(buf, 1) == ERR_BYTE0 and buffer.readu8(buf, 2) == ERR_BYTE1
end

local function query_cmd(
    hid: HidHandle,
    cmd: number,
    key: number,
    index: number,
    payload: { number },
    match_keycode: number?
): buffer
    local req = make_cmd(cmd, key, index, payload)
    local reply = hid.query(req, function(buf: buffer): boolean
        if buffer.len(buf) ~= INPUT_BYTES or buffer.readu8(buf, 0) ~= REPORT_ID then
            return false
        end
        if is_error_frame(buf) then
            return true
        end
        if buffer.readu8(buf, 1) ~= cmd or buffer.readu8(buf, 2) ~= key then
            return false
        end
        if match_keycode ~= nil then
            return read_u16_le(buf, 5) == match_keycode
        end
        return true
    end)
    if is_error_frame(reply) then
        rigpanel.err("invalid_response")
    end
    return reply
end

local function read_basic_info(hid: HidHandle): buffer
    local reply = query_cmd(hid, CMD_INFO, KEY_BASIC_INFO, 0, {}, nil)
    -- Per research doc, wireless firmware can transiently report profileCount (b[8]) == 0.
    if buffer.readu8(reply, 9) == 0 then
        rigpanel.err("invalid_response")
    end
    return reply
end

local function read_firmware(hid: HidHandle): string
    local reply = read_basic_info(hid)
    local b4 = buffer.readu8(reply, 5)
    local b5 = buffer.readu8(reply, 6)
    local b6 = buffer.readu8(reply, 7)
    local b7 = buffer.readu8(reply, 8)
    if b4 > 99 or b5 > 99 or b6 > 99 or b7 > 99 then
        rigpanel.err("invalid_response")
    end
    return string.format("%d.%02d.%02d.%02d", b4, b5, b6, b7)
end

local function trigger_keycode(selector: RigPanelPatchSelector?): (string, number)
    if selector == nil or selector.kind ~= "trigger" then
        rigpanel.err("constraint_violation")
    end
    local code = INPUT_TO_KEYCODE[selector.input]
    if code == nil then
        rigpanel.err("constraint_violation")
    end
    return selector.input, code
end

local function validate_step10(value: any, min_val: number, max_val: number): number
    if type(value) ~= "number" or value % 1 ~= 0 or value < min_val or value > max_val or value % 10 ~= 0 then
        rigpanel.err("constraint_violation")
    end
    return math.floor(value / 10)
end

local function read(hid: HidHandle, key: RigPanelSettingKey, selector: RigPanelPatchSelector?): (RigPanelValue, RigPanelReadContext?)
    if key == "device.firmware_version" then
        return read_firmware(hid), nil
    elseif key == "power.battery" then
        local reply = query_cmd(hid, CMD_INFO, KEY_CURRENT_POWER, 0, {}, nil)
        local percent = buffer.readu8(reply, 6)
        local charging = buffer.readu8(reply, 9)
        if percent > 100 or charging > 1 then
            rigpanel.err("invalid_response")
        end
        return { percent = percent, charging = charging == 1 }, nil
    elseif key == "keyboard.actuation" then
        local reply = query_cmd(hid, CMD_GET, KEY_ACTUATION_GLOBAL_V2, 0, {}, nil)
        local raw = read_u16_le(reply, 7)
        if raw < 10 or raw > 340 then
            rigpanel.err("invalid_response")
        end
        return raw * 10, nil
    elseif key == "keyboard.dead_zone" then
        local reply = query_cmd(hid, CMD_GET, KEY_DEAD_ZONE_GLOBAL_V2, 0, {}, nil)
        -- V2 payload order: keycode at b[4..5], bottom at b[6], top at b[7].
        local bottom = buffer.readu8(reply, 7)
        local top = buffer.readu8(reply, 8)
        if bottom > 100 or top > 100 or bottom ~= top then
            rigpanel.err("invalid_response")
        end
        return bottom * 10, nil
    elseif key == "keyboard.rapid_trigger" then
        local _, code = trigger_keycode(selector)
        local reply = query_cmd(
            hid,
            CMD_GET,
            KEY_RT_PER_KEY_V2,
            0,
            { code % 256, bit32.rshift(code, 8) % 256 },
            code
        )
        local indep = read_u16_le(reply, 3)
        local press_raw = read_u16_le(reply, 7)
        local release_raw = read_u16_le(reply, 9)
        local continuous = buffer.readu8(reply, 11)
        local enabled = buffer.readu8(reply, 12)
        if indep > 1 or continuous > 1 or enabled > 1 then
            rigpanel.err("invalid_response")
        end
        if press_raw < 1 or press_raw > 200 or release_raw < 1 or release_raw > 200 then
            rigpanel.err("invalid_response")
        end
        if indep == 0 and press_raw ~= release_raw then
            rigpanel.err("invalid_response")
        end
        return {
            enabled = enabled == 1,
            continuous = continuous == 1,
            press_um = press_raw * 10,
            release_um = release_raw * 10,
        }, nil
    elseif key == "keyboard.socd" then
        local reply = query_cmd(hid, CMD_GET, KEY_RT_SOCD_STATE, 0, {}, nil)
        local state = buffer.readu8(reply, 5)
        if state > 1 then
            rigpanel.err("invalid_response")
        end
        return state == 1, nil
    elseif key == "keyboard.polling_rate" then
        local reply = query_cmd(hid, CMD_INFO, KEY_POLLING_RATE_GET, 0, {}, nil)
        local rate = CODE_TO_RATE[buffer.readu8(reply, 5)]
        if rate == nil then
            rigpanel.err("invalid_response")
        end
        return rate, nil
    elseif key == "device.active_profile" then
        local reply = read_basic_info(hid)
        local profile_count = buffer.readu8(reply, 9)
        local idx = buffer.readu8(reply, 11)
        if idx >= 6 or idx >= profile_count then
            rigpanel.err("invalid_response")
        end
        return idx + 1, nil
    elseif key == "keyboard.remap" then
        local input_name, src_code = trigger_keycode(selector)
        local reply = query_cmd(
            hid,
            CMD_GET,
            KEY_KEY_BINDING,
            0,
            { src_code % 256, bit32.rshift(src_code, 8) % 256 },
            src_code
        )
        local dst_code = read_u16_le(reply, 7)
        if dst_code == 0 then
            return { kind = "disabled" }, nil
        elseif dst_code == src_code then
            return { kind = "passthrough" }, nil
        end
        local mapped = KEYCODE_TO_INPUT[dst_code]
        if mapped == nil or mapped == input_name then
            rigpanel.err("invalid_response")
        end
        return { kind = "input", input = mapped }, nil
    end
    rigpanel.err("unsupported_capability")
end

local function encode(
    key: RigPanelSettingKey,
    value: RigPanelSettingValue,
    _context: RigPanelReadContext?,
    selector: RigPanelPatchSelector?
): { RigPanelPlannedReport }
    if key == "keyboard.actuation" then
        local raw = validate_step10(value, 100, 3400)
        return {
            make_cmd(CMD_SET, KEY_ACTUATION_GLOBAL_SET, 0, {
                0,
                0,
                raw % 256,
                bit32.rshift(raw, 8) % 256,
            }),
            save_current_profile(),
        }
    elseif key == "keyboard.dead_zone" then
        local raw = validate_step10(value, 0, 1000)
        -- bottom precedes top in b[6], b[7].
        return {
            make_cmd(CMD_SET, KEY_DEAD_ZONE_GLOBAL_SET, 0, { 0, 0, raw, raw }),
            save_current_profile(),
        }
    elseif key == "keyboard.rapid_trigger" then
        local _, code = trigger_keycode(selector)
        if type(value) ~= "table" then
            rigpanel.err("constraint_violation")
        end
        local rt = value :: any
        if type(rt.enabled) ~= "boolean" or type(rt.continuous) ~= "boolean" then
            rigpanel.err("constraint_violation")
        end
        local press_raw = validate_step10(rt.press_um, 10, 2000)
        local release_raw = validate_step10(rt.release_um, 10, 2000)
        local indep = if press_raw ~= release_raw then 1 else 0
        return {
            make_cmd(CMD_SET, KEY_RT_PER_KEY_SET, indep, {
                code % 256,
                bit32.rshift(code, 8) % 256,
                press_raw % 256,
                bit32.rshift(press_raw, 8) % 256,
                release_raw % 256,
                bit32.rshift(release_raw, 8) % 256,
                if rt.continuous then 1 else 0,
                if rt.enabled then 1 else 0,
            }),
            save_current_profile(),
        }
    elseif key == "keyboard.socd" then
        if type(value) ~= "boolean" then
            rigpanel.err("constraint_violation")
        end
        return {
            make_cmd(CMD_SET, KEY_SOCD_SET, 0, { if value then 1 else 0 }),
            save_current_profile(),
        }
    elseif key == "keyboard.polling_rate" then
        local code = if type(value) == "string" then RATE_TO_CODE[value] else nil
        if code == nil then
            rigpanel.err("constraint_violation")
        end
        return {
            make_cmd(CMD_SET, KEY_POLLING_RATE_SET, 0, { code }),
        }
    elseif key == "device.active_profile" then
        if type(value) ~= "number" or value % 1 ~= 0 or value < 1 or value > 6 then
            rigpanel.err("constraint_violation")
        end
        return {
            make_cmd(CMD_SET, KEY_PROFILE_SWITCH, value - 1, {}),
        }
    elseif key == "keyboard.remap" then
        local input_name, src_code = trigger_keycode(selector)
        if type(value) ~= "table" then
            rigpanel.err("constraint_violation")
        end
        local binding = value :: RigPanelTriggerBinding
        local dst_code: number
        if binding.kind == "disabled" then
            dst_code = 0
        elseif binding.kind == "passthrough" then
            dst_code = src_code
        elseif binding.kind == "input" then
            -- Reject self-remap so passthrough stays canonical under Exact readback.
            if binding.input == input_name then
                rigpanel.err("constraint_violation")
            end
            local mapped = INPUT_TO_KEYCODE[binding.input]
            if mapped == nil then
                rigpanel.err("constraint_violation")
            end
            dst_code = mapped
        else
            rigpanel.err("constraint_violation")
        end
        return {
            make_cmd(CMD_SET, KEY_KEY_BINDING_SET, 0, {
                src_code % 256,
                bit32.rshift(src_code, 8) % 256,
                dst_code % 256,
                bit32.rshift(dst_code, 8) % 256,
            }),
            save_current_profile(),
        }
    end
    rigpanel.err("unsupported_capability")
end

return {
    inspect = read_firmware,
    check_write_support = function(hid: HidHandle): string?
        local version = read_firmware(hid)
        return if version == SUPPORTED_DEMO_VERSION then version else nil
    end,
    read = read,
    encode = encode,
}
