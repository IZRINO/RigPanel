--!strict
-- TTGK scalar protocol: ../src/ttgk.rs and ../src/control.rs.
-- Model-level evidence: docs/research/nicehck-pureaural.md.
local REPORT_ID, READ, WRITE = 0x4b, 0x80, 0x01
local VERSION, MIC_GAIN, DAC_DONE, BALANCE = 0x0c, 0x02, 0x04, 0x16
local REPORT_BYTES = 64
local INTER_REPORT_MS = 20
local FIRMWARE_CAP = "device.firmware_version"
local AMPLIFIER_CAP = "audio.amplifier.mode"
local MIC_CAP = "audio.mic.gain"
local BALANCE_CAP = "audio.channel_balance"

type ByteSetting = { opcode: number, replyLength: number, choices: { [number]: string }? }
local BYTE_SETTINGS: { [string]: ByteSetting } = {
    ["audio.device.volume"] = { opcode = 0x85, replyLength = 2 },
    ["audio.output.gain"] = { opcode = 0x19, replyLength = 0,
        choices = { [0] = "low", [1] = "medium", [2] = "high" } },
    [AMPLIFIER_CAP] = { opcode = 0x1d, replyLength = 0,
        choices = { [0] = "class_h", [1] = "class_ab" } },
    ["audio.digital_filter"] = { opcode = 0x11, replyLength = 0,
        choices = { "fast_ll", "fast_pc", "slow_ll", "slow_pc", "non_oversampling" } },
}

type Recovery = { used: boolean }

local function exchange(hid: HidHandle, opcode: number, channel: number?, recovery: Recovery?): buffer
    local request = buffer.fromstring(if channel == nil then string.char(REPORT_ID, READ, opcode)
        else string.char(REPORT_ID, READ, opcode, 4, channel))
    local function matches(reply: buffer): boolean
        return buffer.len(reply) == REPORT_BYTES
            and buffer.readu8(reply, 0) == REPORT_ID
            and buffer.readu8(reply, 1) == READ
            and buffer.readu8(reply, 2) == opcode
            and (channel == nil or buffer.readu8(reply, 4) == channel)
    end
    local tryQuery = hid.try_query
    if recovery ~= nil and not recovery.used and tryQuery ~= nil then
        local reply = tryQuery(request, matches)
        if reply ~= nil then
            return reply
        end
        -- Only a clean input timeout permits an identical query, never a setting resend.
        recovery.used = true
    end
    return hid.query(request, matches)
end

local function firmwareVersion(hid: HidHandle): string?
    local reply = exchange(hid, VERSION, nil, nil)
    local declared = buffer.readu8(reply, 3)
    local available = REPORT_BYTES - 4
    if declared > available then
        return nil
    end
    local text = buffer.readstring(reply, 4, if declared == 0 then available else declared)
    local nul = string.find(text, "\0", 1, true)
    if nul ~= nil then
        text = string.sub(text, 1, nul - 1)
    elseif declared == 0 then
        return nil
    end
    if #text > 32 or not string.match(text, "^[0-9][0-9.]*$")
        or string.sub(text, -1) == "." or string.find(text, "..", 1, true)
    then
        return nil
    end
    return text
end

local function firmware(hid: HidHandle): string
    return firmwareVersion(hid) or rigpanel.err("invalid_response")
end

local function checkWriteSupport(hid: HidHandle): string
    local version = firmwareVersion(hid)
    if version == "0.5" then
        return version
    end
    -- A complete matching reply can still have an unknown version. This is a
    -- resolved compatibility refusal, not an inspection value or a transport failure.
    return rigpanel.err("unsupported_firmware")
end

local function requireLength(reply: buffer, length: number)
    if buffer.readu8(reply, 3) ~= length then
        rigpanel.err("invalid_response")
    end
end

local function channelDb(hid: HidHandle, channel: number, recovery: Recovery?): number
    local reply = exchange(hid, BALANCE, channel, recovery)
    requireLength(reply, 4)
    local db = buffer.readi16(reply, 5) / 256
    if db % 1 ~= 0 then
        rigpanel.err("invalid_response")
    end
    return db
end

local function balance(hid: HidHandle, recovery: Recovery?): number
    local left = channelDb(hid, 0, recovery)
    local leftRetried = recovery ~= nil and recovery.used
    local right = channelDb(hid, 1, recovery)
    if recovery ~= nil and recovery.used and not leftRetried then
        -- A retry on the right must not pair a new result with the pre-timeout left.
        left, right = channelDb(hid, 0, nil), channelDb(hid, 1, nil)
    end
    if right == 0 and left >= -50 and left <= 0 then
        return -left
    elseif left == 0 and right >= -50 and right <= 0 then
        return right
    end
    return rigpanel.err("invalid_response")
end

local function scalar(hid: HidHandle, key: RigPanelSettingKey, recovery: Recovery?): number | string
    local spec = BYTE_SETTINGS[key]
    if spec ~= nil then
        local reply = exchange(hid, spec.opcode, nil, recovery)
        requireLength(reply, spec.replyLength)
        local byte = buffer.readu8(reply, 4)
        if spec.choices ~= nil then
            local choice = spec.choices[byte]
            if choice == nil then
                rigpanel.err("invalid_response")
            end
            return choice
        elseif byte <= 100 then
            return byte
        end
        return rigpanel.err("invalid_response")
    elseif key == MIC_CAP then
        local reply = exchange(hid, MIC_GAIN, nil, recovery)
        requireLength(reply, 2)
        local ticks = buffer.readi16(reply, 4) / 128
        -- Read all in-range half-dB ticks, including values that cannot be restored.
        if ticks % 1 ~= 0 or ticks < -24 or ticks > 24 then
            rigpanel.err("invalid_response")
        end
        return ticks
    elseif key == BALANCE_CAP then
        return balance(hid, recovery)
    end
    return rigpanel.err("unsupported_capability")
end

local function read(hid: HidHandle, key: RigPanelSettingKey): (RigPanelValue, RigPanelReadContext?)
    if key == FIRMWARE_CAP then
        return firmware(hid), nil
    end
    local canRecover = hid.read_phase == "batch"
        or (hid.read_phase == "readback" and (key == MIC_CAP or key == AMPLIFIER_CAP))
    if not canRecover then
        return scalar(hid, key, nil), nil
    end
    local recovery = { used = false }
    local value = scalar(hid, key, recovery)
    if recovery.used and scalar(hid, key, nil) ~= value then
        rigpanel.err("invalid_response")
    end
    return value, nil
end

local function integer(value: RigPanelSettingValue, minimum: number, maximum: number, step: number): number
    if type(value) ~= "number" or value < minimum or value > maximum or (value - minimum) % step ~= 0 then
        return rigpanel.err("constraint_violation")
    end
    return value
end

local function byteValue(spec: ByteSetting, value: RigPanelSettingValue): number
    if spec.choices ~= nil then
        for byte, choice in pairs(spec.choices) do
            if choice == value then
                return byte
            end
        end
        return rigpanel.err("constraint_violation")
    end
    return integer(value, 0, 100, 1)
end

local function output(opcode: number, ...: number): buffer
    return buffer.fromstring(string.char(REPORT_ID, WRITE, opcode, ...))
end

local function channelOutput(channel: number, attenuation: number): buffer
    local report = output(BALANCE, 4, channel, 0, 0)
    buffer.writei16(report, 5, attenuation * 256)
    return report
end

local function encode(key: RigPanelSettingKey, value: RigPanelSettingValue, _context: RigPanelReadContext?): { RigPanelPlannedReport }
    local spec = BYTE_SETTINGS[key]
    if spec ~= nil then
        return { output(spec.opcode, 1, byteValue(spec, value)) }
    elseif key == MIC_CAP then
        local report = output(MIC_GAIN, 2, 0, 0)
        buffer.writei16(report, 4, integer(value, -24, 24, 3) * 128)
        return { { report = report, after_ms = INTER_REPORT_MS }, output(DAC_DONE) }
    elseif key == BALANCE_CAP then
        local amount = integer(value, -50, 50, 1)
        return {
            { report = channelOutput(0, -math.max(amount, 0)), after_ms = INTER_REPORT_MS },
            channelOutput(1, math.min(amount, 0)),
        }
    end
    return rigpanel.err("unsupported_capability")
end

local plugin: RigPanelPlugin = { inspect = firmware, check_write_support = checkWriteSupport, read = read, encode = encode }
return plugin
