//! RGP3 persistent-worker framing protocol.
//!
//! 4-byte-aligned 20-byte header:
//! `magic[4] + version[1] + msg_type[1] + flags[2] + seq_id[4] + subdevice_slot[2] + reserved[2] + payload_len[4]`

use crate::{HostError, MAX_REPLY_BYTES, MAX_REQUEST_BYTES, protocol::Generation};
use rigpanel_plugin_api::{PeripheralPushPayload, SubDeviceDescriptor};
use serde::{Deserialize, Serialize};

pub const RGP3_MAGIC: [u8; 4] = *b"RGP3";
pub const RGP3_VERSION: u8 = 1;
pub const RGP3_HEADER_BYTES: usize = 20;
pub const WORKER_PIPE_ARG: &str = "--rigpanel-worker-pipe";
pub const WORKER_PIPE_PREFIX: &str = r"\\.\pipe\RigPanel.Worker.";

const _: () = assert!(RGP3_HEADER_BYTES == 20);
const _: () = assert!(RGP3_HEADER_BYTES.is_multiple_of(4));

pub const RGP3_ERR_OPERATION_FAILED: u16 = 1;
pub const RGP3_ERR_RESPONSE_TOO_LARGE: u16 = 2;
pub const RGP3_ERR_INVALID_REQUEST: u16 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Rgp3MsgType {
    Hello = 1,
    ControlExternal = 2,
    InspectExternal = 3,
    Shutdown = 4,
    Error = 5,
    SubscribeReports = 6,
    UnsubscribeReports = 7,
    ReportPush = 8,
    ProbeSubDevices = 9,
}

impl Rgp3MsgType {
    pub fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            1 => Some(Self::Hello),
            2 => Some(Self::ControlExternal),
            3 => Some(Self::InspectExternal),
            4 => Some(Self::Shutdown),
            5 => Some(Self::Error),
            6 => Some(Self::SubscribeReports),
            7 => Some(Self::UnsubscribeReports),
            8 => Some(Self::ReportPush),
            9 => Some(Self::ProbeSubDevices),
            _ => None,
        }
    }
}

/// Wire payload for `Rgp3MsgType::SubscribeReports`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubscribeReportsRequest {
    pub alias: String,
    pub usb: (u16, u16),
    pub generation: Generation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<[u64; 8]>,
    #[serde(default)]
    pub subdevice_slot: u16,
}

/// Wire payload for `Rgp3MsgType::UnsubscribeReports`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnsubscribeReportsRequest {
    pub alias: String,
}

/// Wire payload for `Rgp3MsgType::ProbeSubDevices`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeSubDevicesRequest {
    pub usb: (u16, u16),
    pub generation: Generation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<[u64; 8]>,
}

/// Wire reply for `Rgp3MsgType::ProbeSubDevices`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeSubDevicesResponse {
    pub usb: (u16, u16),
    pub target: [u64; 8],
    pub sub_devices: Vec<SubDeviceDescriptor>,
}

/// Unsolicited worker-to-host frame for `Rgp3MsgType::ReportPush`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportPushFrame {
    pub plugin_id: String,
    pub alias: String,
    pub usb: (u16, u16),
    pub subdevice_slot: u16,
    pub attachment: [u64; 8],
    pub events: Vec<PeripheralPushPayload>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgp3Header {
    pub msg_type: Rgp3MsgType,
    pub flags: u16,
    pub seq_id: u32,
    pub subdevice_slot: u16,
    pub payload_len: u32,
}

impl Rgp3Header {
    pub fn encode(self) -> [u8; RGP3_HEADER_BYTES] {
        let mut out = [0u8; RGP3_HEADER_BYTES];
        out[0..4].copy_from_slice(&RGP3_MAGIC);
        out[4] = RGP3_VERSION;
        out[5] = self.msg_type as u8;
        out[6..8].copy_from_slice(&self.flags.to_le_bytes());
        out[8..12].copy_from_slice(&self.seq_id.to_le_bytes());
        out[12..14].copy_from_slice(&self.subdevice_slot.to_le_bytes());
        // reserved[2] at bytes 14..16 is always zero.
        out[16..20].copy_from_slice(&self.payload_len.to_le_bytes());
        out
    }

    pub fn decode(
        bytes: &[u8; RGP3_HEADER_BYTES],
        max_payload: usize,
        too_large: HostError,
    ) -> Result<Self, HostError> {
        if bytes[0..4] != RGP3_MAGIC || bytes[4] != RGP3_VERSION {
            return Err(HostError::InvalidResponse);
        }
        let msg_type = Rgp3MsgType::from_byte(bytes[5]).ok_or(HostError::InvalidResponse)?;
        let flags = u16::from_le_bytes([bytes[6], bytes[7]]);
        let seq_id = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        let subdevice_slot = u16::from_le_bytes([bytes[12], bytes[13]]);
        let reserved = u16::from_le_bytes([bytes[14], bytes[15]]);
        if reserved != 0 {
            return Err(HostError::InvalidResponse);
        }
        let payload_len = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        if payload_len as usize > max_payload {
            return Err(too_large);
        }
        Ok(Self {
            msg_type,
            flags,
            seq_id,
            subdevice_slot,
            payload_len,
        })
    }

    pub fn request(
        msg_type: Rgp3MsgType,
        seq_id: u32,
        payload_len: usize,
    ) -> Result<Self, HostError> {
        if payload_len > MAX_REQUEST_BYTES {
            return Err(HostError::RequestTooLarge);
        }
        Ok(Self {
            msg_type,
            flags: 0,
            seq_id,
            subdevice_slot: 0,
            payload_len: payload_len as u32,
        })
    }

    pub fn reply(
        msg_type: Rgp3MsgType,
        seq_id: u32,
        payload_len: usize,
    ) -> Result<Self, HostError> {
        if payload_len > MAX_REPLY_BYTES {
            return Err(HostError::ResponseTooLarge);
        }
        Ok(Self {
            msg_type,
            flags: 0,
            seq_id,
            subdevice_slot: 0,
            payload_len: payload_len as u32,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgp3_header_is_20_bytes_and_validates_fields() {
        let hdr = Rgp3Header {
            msg_type: Rgp3MsgType::ControlExternal,
            flags: 0x0002,
            seq_id: 0x1234_5678,
            subdevice_slot: 7,
            payload_len: 512,
        };
        let raw = hdr.encode();
        assert_eq!(raw.len(), 20);
        assert_eq!(&raw[0..4], b"RGP3");
        assert_eq!(raw[4], 1);
        assert_eq!(raw[5], Rgp3MsgType::ControlExternal as u8);
        assert_eq!(&raw[14..16], &[0, 0]);
        assert_eq!(
            Rgp3Header::decode(&raw, MAX_REQUEST_BYTES, HostError::RequestTooLarge).unwrap(),
            hdr
        );

        let mut bad_reserved = raw;
        bad_reserved[14] = 1;
        assert!(matches!(
            Rgp3Header::decode(&bad_reserved, MAX_REQUEST_BYTES, HostError::RequestTooLarge),
            Err(HostError::InvalidResponse)
        ));

        let mut bad_magic = raw;
        bad_magic[3] = b'2';
        assert!(matches!(
            Rgp3Header::decode(&bad_magic, MAX_REQUEST_BYTES, HostError::RequestTooLarge),
            Err(HostError::InvalidResponse)
        ));

        let too_big = Rgp3Header {
            msg_type: Rgp3MsgType::ControlExternal,
            flags: 0,
            seq_id: 1,
            subdevice_slot: 0,
            payload_len: (MAX_REPLY_BYTES + 1) as u32,
        }
        .encode();
        assert!(matches!(
            Rgp3Header::decode(&too_big, MAX_REPLY_BYTES, HostError::ResponseTooLarge),
            Err(HostError::ResponseTooLarge)
        ));

        for msg_type in [
            Rgp3MsgType::SubscribeReports,
            Rgp3MsgType::UnsubscribeReports,
            Rgp3MsgType::ReportPush,
            Rgp3MsgType::ProbeSubDevices,
        ] {
            let encoded = Rgp3Header {
                msg_type,
                flags: 0,
                seq_id: 42,
                subdevice_slot: 3,
                payload_len: 128,
            }
            .encode();
            assert_eq!(encoded.len(), RGP3_HEADER_BYTES);
            let decoded =
                Rgp3Header::decode(&encoded, MAX_REQUEST_BYTES, HostError::RequestTooLarge)
                    .unwrap();
            assert_eq!(decoded.msg_type, msg_type);
            assert_eq!(decoded.seq_id, 42);
            assert_eq!(decoded.subdevice_slot, 3);
            assert_eq!(decoded.payload_len, 128);
        }
    }
}
