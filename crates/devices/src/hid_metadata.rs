//! Path-free descriptions of present Windows HID top-level collections.

use crate::UsbId;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum HidParentKind {
    /// USB parent chain was not proven within the two-hop physical USB check.
    #[default]
    Unproven,
    /// Immediate parent is the matching physical USB device (single-interface / non-composite).
    UsbDirect,
    /// Grandparent is the matching physical USB device via an interface node.
    UsbComposite,
    /// Parent chain passes through more than two hops beneath a matching physical USB device.
    UsbDeeper,
    /// Parent chain passes through a Bluetooth (`BTHLE`/`BTHENUM`/`BTH`) transport node.
    Bluetooth,
    /// Parent chain includes an `ACPI` platform bus node without a matching USB/Bluetooth node.
    Acpi,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct HidCollectionMetadata {
    pub model: Option<UsbId>,
    pub usb: bool,
    pub interface_number: Option<u8>,
    pub parent: HidParentKind,
    pub descriptor: Option<HidDescriptorMetadata>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct HidDescriptorMetadata {
    pub usage_page: u16,
    pub usage: u16,
    pub input: HidReportMetadata,
    pub output: HidReportMetadata,
    pub feature: HidReportMetadata,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct HidReportMetadata {
    /// Maximum Windows report length including the report ID byte.
    /// Zero means this direction is absent.
    pub bytes: u16,
    /// Distinct IDs proved from the Windows preparsed descriptor.
    pub ids: Vec<u8>,
    /// Whether every possible ID was resolved, or this direction is absent.
    /// If false, `ids` may contain only part of the descriptor's IDs.
    pub ids_complete: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum HidMetadataIssue {
    InterfaceDetail,
    OpenDescriptor,
    Attributes,
    Descriptor,
    ReportIds,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HidMetadataGroup {
    pub metadata: HidCollectionMetadata,
    pub count: usize,
    pub issues: Vec<HidMetadataIssue>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HidListError {
    UnsupportedPlatform,
    Windows { operation: &'static str, code: u32 },
}

impl std::fmt::Display for HidListError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::UnsupportedPlatform => f.write_str("HID collection enumeration requires Windows"),
            Self::Windows { operation, code } => write!(f, "{operation}: Windows error {code}"),
        }
    }
}

impl std::error::Error for HidListError {}

/// Enumerate current HID collection metadata without opening a report
/// transport or exposing paths, physical instance identifiers, or serials.
pub fn list_hid_collections() -> Result<Vec<HidMetadataGroup>, HidListError> {
    #[cfg(windows)]
    {
        crate::windows::list_hid_collections()
    }
    #[cfg(not(windows))]
    {
        Err(HidListError::UnsupportedPlatform)
    }
}
