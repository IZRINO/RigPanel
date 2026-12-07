--!strict
-- TTGK protocol: ../src/ttgk.rs, ../src/control.rs, and the pureaural-peq-direct pilot.
local REPORT_ID, READ, WRITE = 0x4b, 0x80, 0x01
local VERSION, MIC_GAIN, DAC_DONE, BALANCE = 0x0c, 0x02, 0x04, 0x16
local EQ, EQ_DONE, EQ_FLASH, DAC_GAIN = 0x09, 0x0a, 0x01, 0x03
local BAND_COUNT, PEAK, SAMPLE_RATE = 10, 2, 96000
local FLASH_FRAME = BAND_COUNT + 2 -- after the bands and EQ_DONE
local REPORT_BYTES = 64
local INTER_REPORT_MS = 20
local FIRMWARE_CAP = "device.firmware_version"
local AMPLIFIER_CAP = "audio.amplifier.mode"
local MIC_CAP = "audio.mic.gain"
local BALANCE_CAP = "audio.channel_balance"
local PEQ_CAP = "audio.eq.peq"
local PEQ_INDEX = "setting.peq_preset_index"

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

local function exchange(hid: HidHandle, opcode: number, selector: number?, recovery: Recovery?): buffer
    local request = buffer.fromstring(if selector == nil then string.char(REPORT_ID, READ, opcode)
        elseif opcode == EQ then string.char(REPORT_ID, READ, opcode, 0, 0, selector)
        else string.char(REPORT_ID, READ, opcode, 4, selector))
    local selectorByte = if opcode == EQ then 5 else 4
    local function matches(reply: buffer): boolean
        return buffer.len(reply) == REPORT_BYTES
            and buffer.readu8(reply, 0) == REPORT_ID
            and buffer.readu8(reply, 1) == READ
            and buffer.readu8(reply, 2) == opcode
            and (selector == nil or buffer.readu8(reply, selectorByte) == selector)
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

local function dacGain(hid: HidHandle, recovery: Recovery?): number
    local reply = exchange(hid, DAC_GAIN, nil, recovery)
    requireLength(reply, 2)
    local gain = buffer.readi16(reply, 4) / 256
    if gain % 1 ~= 0 or gain < -12 or gain > 8 then
        rigpanel.err("invalid_response")
    end
    return gain
end

local function bandReply(hid: HidHandle, index: number, recovery: Recovery?): buffer
    local reply = exchange(hid, EQ, index, recovery)
    requireLength(reply, 0)
    return reply
end

local function presetIndex(hid: HidHandle): number
    local preset = buffer.readu8(bandReply(hid, 0, nil), 36)
    for index = 1, BAND_COUNT - 1 do
        if buffer.readu8(bandReply(hid, index, nil), 36) ~= preset then
            rigpanel.err("invalid_response")
        end
    end
    return preset
end

local function q8ToCenti(raw: number): number
    return math.sign(raw) * math.floor((math.abs(raw) * 100 + 128) / 256)
end

local function centiToQ8(value: number): number
    return math.floor((value * 256 + 50) / 100)
end

local function bandReport(band: RigPanelEqBand, index: number, preamp: number, preset: number): buffer
    local report = buffer.create(37)
    buffer.writestring(report, 0, string.char(REPORT_ID, WRITE, EQ, 33, 0, index))
    for i, word in ipairs(rigpanel.dsp.peaking_biquad_q2_30(band, SAMPLE_RATE)) do
        buffer.writei32(report, 8 + (i - 1) * 4, word)
    end
    buffer.writeu16(report, 28, band.frequency_hz)
    buffer.writei16(report, 30, centiToQ8(band.q_centi))
    buffer.writei16(report, 32, centiToQ8(band.gain_cdb))
    buffer.writeu8(report, 34, PEAK)
    buffer.writei8(report, 35, preamp)
    buffer.writeu8(report, 36, preset)
    return report
end

local function peqSnapshot(hid: HidHandle, recovery: Recovery?): (RigPanelEqCurve, number, string)
    local preset: number? = nil
    local offset: number? = nil
    local bands, raw = {}, {}
    for index = 0, BAND_COUNT - 1 do
        local reply = bandReply(hid, index, recovery)
        local currentPreset, currentOffset = buffer.readu8(reply, 36), buffer.readi8(reply, 35)
        if (preset ~= nil and preset ~= currentPreset) or (offset ~= nil and offset ~= currentOffset) then
            rigpanel.err("invalid_response")
        end
        local band = {
            frequency_hz = buffer.readu16(reply, 28),
            gain_cdb = q8ToCenti(buffer.readi16(reply, 32)),
            q_centi = q8ToCenti(buffer.readi16(reply, 30)),
        }
        -- A restorable snapshot must reproduce every filter word, its parameters and type.
        local filter = buffer.readstring(reply, 8, 29)
        local reconstructed = bandReport(band, index, currentOffset, currentPreset)
        if buffer.readstring(reconstructed, 8, 29) ~= filter then
            rigpanel.err("invalid_response")
        end
        bands[index + 1], raw[index + 1] = band, filter
        preset, offset = currentPreset, currentOffset
    end
    local preamp = dacGain(hid, recovery)
    if preamp ~= offset or preset == nil then
        rigpanel.err("invalid_response")
    end
    return { bands = bands, preamp_db = preamp }, preset, table.concat(raw)
end

local function readPeq(hid: HidHandle): (RigPanelEqCurve, number)
    local recovery = { used = false }
    local curve, preset, raw = peqSnapshot(hid, recovery)
    if recovery.used then
        -- The device echoes the band index but has no transaction ID.
        local repeated, repeatedPreset, repeatedRaw = peqSnapshot(hid, nil)
        if repeated.preamp_db ~= curve.preamp_db or repeatedPreset ~= preset or repeatedRaw ~= raw then
            rigpanel.err("invalid_response")
        end
    end
    return curve, preset
end

-- A settings batch has one VM and one bound handle. If it reads both keys,
-- the independently confirmed index must still identify the curve it just read.
local batchCurveIndex: number? = nil

local function read(hid: HidHandle, key: RigPanelSettingKey): (RigPanelValue, RigPanelReadContext?)
    if key == FIRMWARE_CAP then
        return firmware(hid), nil
    elseif key == PEQ_CAP then
        local curve, index = readPeq(hid)
        batchCurveIndex = if hid.read_phase == "batch" then index else nil
        return curve, index
    elseif key == PEQ_INDEX then
        local index = presetIndex(hid)
        if hid.read_phase == "batch" and batchCurveIndex ~= nil and index ~= batchCurveIndex then
            rigpanel.err("invalid_response")
        end
        batchCurveIndex = nil
        return index, nil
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

local function peqPlan(value: RigPanelSettingValue, context: RigPanelReadContext?): { RigPanelPlannedReport }
    if type(value) ~= "table" or #value.bands ~= BAND_COUNT or type(context) ~= "number"
        or context < 0 or context > 255 or context % 1 ~= 0 then
        return rigpanel.err("unsafe_write")
    end
    local frames: { RigPanelPlannedReport } = {}
    for i, band in ipairs(value.bands) do
        frames[i] = { report = bandReport(band, i - 1, value.preamp_db, context), after_ms = INTER_REPORT_MS }
    end
    frames[11] = { report = output(EQ_DONE, 4, 0, 0, 0xff, 0xff), after_ms = INTER_REPORT_MS }
    frames[FLASH_FRAME] = { report = output(EQ_FLASH), after_ms = INTER_REPORT_MS }
    local gain = output(DAC_GAIN, 2, 0, 0)
    buffer.writei16(gain, 4, value.preamp_db * 256)
    frames[13] = { report = gain, after_ms = INTER_REPORT_MS }
    frames[14] = output(DAC_DONE)
    return frames
end

local function encode(key: RigPanelSettingKey, value: RigPanelSettingValue, context: RigPanelReadContext?): { RigPanelPlannedReport }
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
    elseif key == PEQ_CAP then
        return peqPlan(value, context)
    end
    return rigpanel.err("unsupported_capability")
end

local function write(hid: HidHandle, key: RigPanelSettingKey, _value: RigPanelSettingValue, frames: { buffer })
    if key == PEQ_CAP and #frames ~= 14 then
        rigpanel.err("unsafe_write")
    end
    for i, frame in ipairs(frames) do
        hid.send(frame)
        if key == PEQ_CAP and i == FLASH_FRAME then
            -- Flash has been sent. Wait for a valid DAC response before committing the gain.
            local recovery = { used = false }
            local ready = dacGain(hid, recovery)
            if recovery.used and dacGain(hid, nil) ~= ready then
                rigpanel.err("invalid_response")
            end
        end
    end
end

local plugin: RigPanelPlugin = { inspect = firmware, check_write_support = checkWriteSupport,
    read = read, encode = encode, write = write }
return plugin
