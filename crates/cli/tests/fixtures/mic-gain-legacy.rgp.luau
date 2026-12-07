--[[rigpanel
schema_version = 3
version = "1.0.0"
grant_version = 1
plugin_id = "example.mic-gain-fixture"
device = "Synthetic Microphone Gain"
short_name = "Synthetic"
category = "dac_amp"
power_source = "wired_only"
capabilities = [
    { id = "audio.mic.gain", type = "integer", unit = "decibel", min = -12, max = 12, step = 3, access = "adjust", readback = "exact" },
]

[match]
vid = 0x1234
pid = 0x5678
connection = "usb_type_c"

[hid]
interface = 0
usage_page = 0x000c
usage = 0x0001
input_bytes = 4
output_bytes = 4
input_report_id = 0x4b
output_report_id = 0x4b
]]

local function frame(...)
    return buffer.fromstring(string.char(75, ...))
end

return {
    read = function(hid, key)
        assert(key == "audio.mic.gain")
        local reply = hid.query(frame(128, 16), function(candidate)
            return buffer.readu8(candidate, 1) == 128
        end)
        local kind = buffer.readu8(reply, 3)
        if kind == 1 then return 1.5 end
        if kind == 2 then return "-3" end
        return buffer.readi8(reply, 2)
    end,
    encode = function(key, value)
        assert(key == "audio.mic.gain")
        if value == 6 then rigpanel.err("unsafe_write") end
        return {{ report = frame(1, value % 256) }}
    end,
    write = function(hid, key, value, frames)
        assert(key == "audio.mic.gain" and buffer.readi8(frames[1], 2) == value)
        hid.send(frames[1])
    end,
}
