--[[rigpanel
schema_version = 1
grant_version = 1
plugin_id = "example.pureaural-demo"
device = "NICEHCK PureAural (Luau demo)"
short_name = "PureAural demo"
category = "dac_amp"
power_source = "wired_only"
capabilities = [
    { id = "device.firmware_version", type = "firmware_version", access = "read", readback = "exact" },
    { id = "audio.device.volume", type = "integer", unit = "percent", min = 0, max = 100, step = 1, access = ["read", "adjust"], readback = "exact" },
    { id = "audio.output.gain", type = "choice", values = ["low", "medium", "high"], access = ["read", "adjust"], readback = "exact" },
]

[match]
vid = 0x3302
pid = 0x4322
connection = "usb_type_c"

[hid]
interface = 0
usage_page = 0x000c
usage = 0x0001
input_bytes = 64
output_bytes = 64
input_report_id = 0x4b
output_report_id = 0x4b
]]
--!strict
-- Offline authoring example. Protocol evidence: docs/research/nicehck-pureaural.md.

local REPORT_ID = 0x4b
local READ = 0x80
local WRITE = 0x01
local VERSION = 0x0c
local VOLUME = 0x85
local GAIN = 0x19
local FIRMWARE_CAP = "device.firmware_version"
local VOLUME_CAP = "audio.device.volume"
local GAIN_CAP = "audio.output.gain"
local GAIN_KEYS = table.freeze({ "low", "medium", "high" })

local function query(hid: HidHandle, opcode: number): buffer
    local request = buffer.fromstring(string.char(REPORT_ID, READ, opcode))
    return hid.query(request, function(report)
        return buffer.len(report) == 64
            and buffer.readu8(report, 0) == REPORT_ID
            and buffer.readu8(report, 1) == READ
            and buffer.readu8(report, 2) == opcode
    end)
end

local function firmware(hid: HidHandle): string
    local report = query(hid, VERSION)
    local declared = buffer.readu8(report, 3)
    local available = buffer.len(report) - 4
    if declared > available then
        rigpanel.err("invalid_response")
    end
    local length = if declared == 0 then available else declared
    local text = buffer.readstring(report, 4, length)
    local nul = string.find(text, "\0", 1, true)
    if nul ~= nil then
        text = string.sub(text, 1, nul - 1)
    elseif declared == 0 then
        rigpanel.err("invalid_response")
    end
    return text
end

local function scalar(hid: HidHandle, opcode: number, declared: number): number
    local report = query(hid, opcode)
    if buffer.readu8(report, 3) ~= declared then
        rigpanel.err("invalid_response")
    end
    return buffer.readu8(report, 4)
end

local function read(hid: HidHandle, capability: string): (RigPanelValue, RigPanelReadContext?)
    if capability == FIRMWARE_CAP then
        return firmware(hid), nil
    elseif capability == VOLUME_CAP then
        return scalar(hid, VOLUME, 2), nil
    elseif capability == GAIN_CAP then
        local gain = scalar(hid, GAIN, 0)
        if gain >= #GAIN_KEYS then
            rigpanel.err("invalid_response")
        end
        return GAIN_KEYS[gain + 1], nil
    end
    return rigpanel.err("unsupported_capability")
end

local function checked_firmware(hid: HidHandle): string
    local version = firmware(hid)
    if version ~= "0.5" then
        rigpanel.err("unsupported_firmware")
    end
    return version
end

local function volume_byte(value: RigPanelValue): number
    if type(value) ~= "number" then
        return rigpanel.err("constraint_violation")
    end
    if value < 0 or value > 100 or value ~= math.floor(value) then
        return rigpanel.err("constraint_violation")
    end
    return value
end

local function gain_byte(value: RigPanelValue): number
    for index, key in GAIN_KEYS do
        if value == key then
            return index - 1
        end
    end
    return rigpanel.err("constraint_violation")
end

local function encode(capability: string, value: RigPanelValue, _context: RigPanelReadContext?): { buffer }
    local opcode: number
    local byte: number
    if capability == VOLUME_CAP then
        opcode, byte = VOLUME, volume_byte(value)
    elseif capability == GAIN_CAP then
        opcode, byte = GAIN, gain_byte(value)
    else
        return rigpanel.err("unsupported_capability")
    end
    return { buffer.fromstring(string.char(REPORT_ID, WRITE, opcode, 1, byte)) }
end

local plugin: RigPanelPlugin = {
    inspect = firmware,
    check_write_support = checked_firmware,
    read = read,
    encode = encode,
}

return plugin
