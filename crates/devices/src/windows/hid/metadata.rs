use std::collections::{BTreeMap, BTreeSet};

use windows_sys::Win32::{
    Devices::{
        HumanInterfaceDevice::{
            HIDP_STATUS_REPORT_DOES_NOT_EXIST, HidP_Feature, HidP_InitializeReportForID,
        },
        Usb::GUID_DEVINTERFACE_USB_DEVICE,
    },
    Foundation::{ERROR_NO_MORE_ITEMS, NTSTATUS},
};

use super::{
    DeviceSet, GUID, HIDD_ATTRIBUTES, HIDP_BUTTON_CAPS, HIDP_CAPS, HIDP_REPORT_TYPE,
    HIDP_STATUS_SUCCESS, HIDP_VALUE_CAPS, Handle, HidD_GetAttributes, HidD_GetHidGuid,
    HidD_GetPreparsedData, HidP_GetButtonCaps, HidP_GetCaps, HidP_GetValueCaps, HidP_Input,
    HidP_Output, PreparsedData, SP_DEVICE_INTERFACE_DATA, SetupDiEnumDeviceInterfaces,
    interface_device, interface_path, last_error, null, parent, size_of, with_node_hardware_ids,
};
use crate::{
    DiscoveryError, HidCollectionMetadata, HidDescriptorMetadata, HidListError, HidMetadataGroup,
    HidMetadataIssue, HidParentKind, HidReportMetadata, UsbId,
};

#[derive(Default)]
struct Entry {
    metadata: HidCollectionMetadata,
    issues: Vec<HidMetadataIssue>,
}

pub(crate) fn list_hid_collections() -> Result<Vec<HidMetadataGroup>, HidListError> {
    let mut guid = GUID::default();
    // SAFETY: HidD_GetHidGuid writes the class GUID into a valid out buffer.
    unsafe { HidD_GetHidGuid(&mut guid) };
    let set = DeviceSet::present(&guid).map_err(|error| match error {
        DiscoveryError::UnsupportedPlatform => HidListError::UnsupportedPlatform,
        DiscoveryError::Windows { operation, code } => HidListError::Windows { operation, code },
    })?;
    let usb = physical_usb_nodes();
    let mut groups = BTreeMap::new();

    for index in 0.. {
        let mut entry = SP_DEVICE_INTERFACE_DATA {
            cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: set is live and the initialized output has the correct size.
        // A null device filter requests all present top-level HID collections.
        if unsafe { SetupDiEnumDeviceInterfaces(set.0, null(), &guid, index, &mut entry) } == 0 {
            let code = last_error();
            if code == ERROR_NO_MORE_ITEMS {
                return Ok(finish_groups(groups));
            }
            return Err(HidListError::Windows {
                operation: "SetupDiEnumDeviceInterfaces",
                code,
            });
        }
        let entry = match interface_device(&set, &entry).and_then(|(node, bytes)| {
            interface_path(&set, &entry, bytes, node).map(|path| (node, path))
        }) {
            Ok((node, path)) => {
                let mut entry = inspect_descriptor(&path);
                if let Some(model) = entry.metadata.model {
                    (
                        entry.metadata.usb,
                        entry.metadata.interface_number,
                        entry.metadata.parent,
                    ) = usb_parent_evidence(node, model, &usb, parent, interface_ids);
                }
                entry
            }
            Err(_) => Entry {
                issues: vec![HidMetadataIssue::InterfaceDetail],
                ..Entry::default()
            },
        };
        group_entry(&mut groups, entry);
    }
    unreachable!()
}

type Groups = BTreeMap<HidCollectionMetadata, (usize, BTreeSet<HidMetadataIssue>)>;

fn group_entry(groups: &mut Groups, entry: Entry) {
    let (count, issues) = groups.entry(entry.metadata).or_default();
    *count += 1;
    issues.extend(entry.issues);
}

fn finish_groups(groups: Groups) -> Vec<HidMetadataGroup> {
    groups
        .into_iter()
        .map(|(metadata, (count, issues))| HidMetadataGroup {
            metadata,
            count,
            issues: issues.into_iter().collect(),
        })
        .collect()
}

fn inspect_descriptor(path: &[u16]) -> Entry {
    inspect_descriptor_from_source(path, &WindowsDescriptor)
}

trait DescriptorSource {
    type Preparsed;

    fn attributes(&self, handle: &Handle) -> Option<UsbId>;
    fn preparsed(&self, handle: &Handle) -> Option<Self::Preparsed>;
    fn caps(&self, preparsed: &Self::Preparsed) -> Option<HIDP_CAPS>;
    fn initialize_for_id(
        &self,
        preparsed: &Self::Preparsed,
        direction: HIDP_REPORT_TYPE,
        id: u8,
        scratch: &mut [u8],
    ) -> NTSTATUS;
    fn button_caps(
        &self,
        preparsed: &Self::Preparsed,
        direction: HIDP_REPORT_TYPE,
        caps: &mut [HIDP_BUTTON_CAPS],
    ) -> bool;
    fn value_caps(
        &self,
        preparsed: &Self::Preparsed,
        direction: HIDP_REPORT_TYPE,
        caps: &mut [HIDP_VALUE_CAPS],
    ) -> bool;
}

struct WindowsDescriptor;

impl DescriptorSource for WindowsDescriptor {
    type Preparsed = PreparsedData;

    fn attributes(&self, handle: &Handle) -> Option<UsbId> {
        let mut attributes = HIDD_ATTRIBUTES {
            Size: size_of::<HIDD_ATTRIBUTES>() as u32,
            ..Default::default()
        };
        // SAFETY: handle is live and the attributes buffer has its correct size.
        unsafe { HidD_GetAttributes(handle.0, &mut attributes) }.then_some(UsbId {
            vid: attributes.VendorID,
            pid: attributes.ProductID,
        })
    }

    fn preparsed(&self, handle: &Handle) -> Option<Self::Preparsed> {
        let mut raw = 0;
        // SAFETY: handle is live and raw holds a single opaque descriptor handle.
        let ok = unsafe { HidD_GetPreparsedData(handle.0, &mut raw) };
        (ok && raw != 0).then(|| PreparsedData(raw))
    }

    fn caps(&self, preparsed: &Self::Preparsed) -> Option<HIDP_CAPS> {
        let mut caps = HIDP_CAPS::default();
        // SAFETY: preparsed owns valid data for this collection, caps is writable.
        let status = unsafe { HidP_GetCaps(preparsed.0, &mut caps) };
        (status == HIDP_STATUS_SUCCESS).then_some(caps)
    }

    fn initialize_for_id(
        &self,
        preparsed: &Self::Preparsed,
        direction: HIDP_REPORT_TYPE,
        id: u8,
        scratch: &mut [u8],
    ) -> NTSTATUS {
        // This HidP parser uses only preparsed metadata and caller-owned scratch.
        // It has no device handle and cannot transmit or receive a report.
        // SAFETY: preparsed is live, and scratch is writable for exactly the
        // nonzero direction length returned by HidP_GetCaps.
        unsafe {
            HidP_InitializeReportForID(
                direction,
                id,
                preparsed.0,
                scratch.as_mut_ptr(),
                scratch.len() as u32,
            )
        }
    }

    fn button_caps(
        &self,
        preparsed: &Self::Preparsed,
        direction: HIDP_REPORT_TYPE,
        caps: &mut [HIDP_BUTTON_CAPS],
    ) -> bool {
        let mut count = caps.len() as u16;
        // SAFETY: caps has the reported capacity and preparsed remains live.
        let status =
            unsafe { HidP_GetButtonCaps(direction, caps.as_mut_ptr(), &mut count, preparsed.0) };
        status == HIDP_STATUS_SUCCESS && usize::from(count) == caps.len()
    }

    fn value_caps(
        &self,
        preparsed: &Self::Preparsed,
        direction: HIDP_REPORT_TYPE,
        caps: &mut [HIDP_VALUE_CAPS],
    ) -> bool {
        let mut count = caps.len() as u16;
        // SAFETY: caps has the reported capacity and preparsed remains live.
        let status =
            unsafe { HidP_GetValueCaps(direction, caps.as_mut_ptr(), &mut count, preparsed.0) };
        status == HIDP_STATUS_SUCCESS && usize::from(count) == caps.len()
    }
}

fn inspect_descriptor_from_source(path: &[u16], source: &impl DescriptorSource) -> Entry {
    let mut entry = Entry::default();
    // Zero desired access obtains a descriptor handle even for some system
    // collections with exclusive report access. It cannot read/write reports.
    let Ok(handle) = Handle::open(path, 0, 0) else {
        entry.issues.push(HidMetadataIssue::OpenDescriptor);
        return entry;
    };
    entry.metadata.model = source.attributes(&handle);
    if entry.metadata.model.is_none() {
        entry.issues.push(HidMetadataIssue::Attributes);
    }

    let Some(preparsed) = source.preparsed(&handle) else {
        entry.issues.push(HidMetadataIssue::Descriptor);
        return entry;
    };
    let Some(caps) = source.caps(&preparsed) else {
        entry.issues.push(HidMetadataIssue::Descriptor);
        return entry;
    };
    let input = describe_direction(
        source,
        &preparsed,
        HidP_Input,
        caps.InputReportByteLength,
        caps.NumberInputButtonCaps,
        caps.NumberInputValueCaps,
    );
    let output = describe_direction(
        source,
        &preparsed,
        HidP_Output,
        caps.OutputReportByteLength,
        caps.NumberOutputButtonCaps,
        caps.NumberOutputValueCaps,
    );
    let feature = describe_direction(
        source,
        &preparsed,
        HidP_Feature,
        caps.FeatureReportByteLength,
        caps.NumberFeatureButtonCaps,
        caps.NumberFeatureValueCaps,
    );
    if !input.ids_complete || !output.ids_complete || !feature.ids_complete {
        entry.issues.push(HidMetadataIssue::ReportIds);
    }
    entry.metadata.descriptor = Some(HidDescriptorMetadata {
        usage_page: caps.UsagePage,
        usage: caps.Usage,
        input,
        output,
        feature,
    });
    entry
}

fn describe_direction<S: DescriptorSource>(
    source: &S,
    preparsed: &S::Preparsed,
    kind: HIDP_REPORT_TYPE,
    bytes: u16,
    button_count: u16,
    value_count: u16,
) -> HidReportMetadata {
    let mut ids = BTreeSet::new();
    let mut complete = true;
    if bytes != 0 {
        let mut scratch = vec![0; usize::from(bytes)];
        for id in 0..=u8::MAX {
            scratch.fill(0);
            match source.initialize_for_id(preparsed, kind, id, &mut scratch) {
                HIDP_STATUS_SUCCESS => {
                    ids.insert(id);
                }
                HIDP_STATUS_REPORT_DOES_NOT_EXIST => {}
                _ => complete = false,
            }
        }
        complete &= !ids.is_empty();
    }

    // Capability arrays also prove individual IDs. They can disagree with
    // initialization and omit reports that carry only constant fields.
    // On Windows 11, HidP_InitializeReportForID for HidP_Output/HidP_Feature
    // can validate against an Input report ID when Input caps exist, returning
    // SUCCESS for an Input ID and REPORT_DOES_NOT_EXIST for Output/Feature IDs
    // proved by capability arrays. Because button/value caps omit constant-only
    // reports, any disagreement must stay ids_complete=false rather than
    // fabricating completeness from capability arrays alone.
    let mut capability_ids = BTreeSet::new();
    if button_count != 0 {
        let mut caps = vec![HIDP_BUTTON_CAPS::default(); usize::from(button_count)];
        if source.button_caps(preparsed, kind, &mut caps) {
            capability_ids.extend(caps.iter().map(|cap| cap.ReportID));
        } else {
            complete = false;
        }
    }
    if value_count != 0 {
        let mut caps = vec![HIDP_VALUE_CAPS::default(); usize::from(value_count)];
        if source.value_caps(preparsed, kind, &mut caps) {
            capability_ids.extend(caps.iter().map(|cap| cap.ReportID));
        } else {
            complete = false;
        }
    }
    complete &= capability_ids.is_subset(&ids);
    ids.extend(capability_ids);
    HidReportMetadata {
        bytes,
        ids: ids.into_iter().collect(),
        ids_complete: complete,
    }
}

fn physical_usb_nodes() -> BTreeMap<u32, Vec<String>> {
    let mut nodes = BTreeMap::new();
    if let Ok(set) = DeviceSet::present(&GUID_DEVINTERFACE_USB_DEVICE) {
        let _ = set.visit(|info| {
            nodes.insert(info.DevInst, set.hardware_ids(info).unwrap_or_default());
            Ok(())
        });
    }
    nodes
}

fn interface_ids(node: u32) -> Vec<String> {
    with_node_hardware_ids(node, |data| {
        data.split(|&word| word == 0)
            .take_while(|id| !id.is_empty())
            .filter_map(|id| String::from_utf16(id).ok())
            .collect()
    })
    .unwrap_or_default()
}

const MAX_PARENT_HOPS: usize = 6;

fn usb_parent_evidence(
    collection: u32,
    model: UsbId,
    usb_nodes: &BTreeMap<u32, Vec<String>>,
    parent: impl Fn(u32) -> Option<u32>,
    interface_ids: impl Fn(u32) -> Vec<String>,
) -> (bool, Option<u8>, HidParentKind) {
    let model_id = format!(r"USB\VID_{:04X}&PID_{:04X}", model.vid, model.pid);
    let belongs_to_model = |ids: &[String]| ids.iter().any(|id| id.eq_ignore_ascii_case(&model_id));
    let Some(interface) = parent(collection) else {
        return (false, None, HidParentKind::Unproven);
    };
    if let Some(physical) = usb_nodes.get(&interface) {
        return if belongs_to_model(physical) {
            (true, None, HidParentKind::UsbDirect)
        } else {
            (false, None, HidParentKind::Unproven)
        };
    }
    let next = parent(interface);
    if let Some(physical) = next.and_then(|node| usb_nodes.get(&node)) {
        if !belongs_to_model(physical) {
            return (false, None, HidParentKind::Unproven);
        }
        // A composite interface must use the same exact hardware ID form as the
        // verified transport. Collection path fragments are not interface evidence.
        let prefix = format!("{model_id}&MI_");
        let mut interface_numbers = interface_ids(interface).into_iter().filter_map(|id| {
            let (candidate, number) = id.split_at_checked(prefix.len())?;
            if candidate.eq_ignore_ascii_case(&prefix)
                && number.len() == 2
                && number.bytes().all(|byte| byte.is_ascii_hexdigit())
            {
                u8::from_str_radix(number, 16).ok()
            } else {
                None
            }
        });
        let number = interface_numbers
            .next()
            .filter(|number| interface_numbers.all(|other| other == *number));
        return (true, number, HidParentKind::UsbComposite);
    }
    let kind = classify_non_direct_parent(
        interface,
        next,
        usb_nodes,
        belongs_to_model,
        parent,
        interface_ids,
    );
    (false, None, kind)
}

fn classify_non_direct_parent(
    first_parent: u32,
    second_parent: Option<u32>,
    usb_nodes: &BTreeMap<u32, Vec<String>>,
    belongs_to_model: impl Fn(&[String]) -> bool,
    parent: impl Fn(u32) -> Option<u32>,
    interface_ids: impl Fn(u32) -> Vec<String>,
) -> HidParentKind {
    let mut saw_bt = false;
    let mut saw_acpi = false;
    let mut current = Some(first_parent);
    for hop in 0..MAX_PARENT_HOPS {
        let Some(node) = current else {
            break;
        };
        if hop >= 2
            && let Some(physical) = usb_nodes.get(&node)
        {
            if belongs_to_model(physical) {
                return HidParentKind::UsbDeeper;
            }
            break;
        }
        for id in interface_ids(node) {
            if starts_with_ascii_ignore_case(&id, r"BTHLE\")
                || starts_with_ascii_ignore_case(&id, r"BTHENUM\")
                || starts_with_ascii_ignore_case(&id, r"BTH\")
            {
                saw_bt = true;
            } else if starts_with_ascii_ignore_case(&id, r"ACPI\") {
                saw_acpi = true;
            }
        }
        current = if hop == 0 {
            second_parent
        } else {
            parent(node)
        };
    }
    if saw_bt {
        HidParentKind::Bluetooth
    } else if saw_acpi {
        HidParentKind::Acpi
    } else {
        HidParentKind::Unproven
    }
}

fn starts_with_ascii_ignore_case(value: &str, prefix: &str) -> bool {
    value
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn successful_descriptor_reports_proven_ids_without_report_io() {
        use std::os::windows::ffi::OsStrExt;

        let path = std::env::current_exe().unwrap();
        let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        for (extra_input_id, output_id, expected_input_ids, expected_output_ids) in [
            (None, Some(0x02), vec![0x4b], vec![0x02]),
            (Some(0x01), Some(0x02), vec![0x01, 0x4b], vec![0x02]),
            (None, Some(0x00), vec![0x4b], vec![0x00]),
            (None, None, vec![0x4b], vec![]),
        ] {
            let source = SyntheticDescriptor {
                extra_input_id,
                output_id,
                ..SyntheticDescriptor::default()
            };
            let (entry, calls) =
                super::super::probe::observe(|| inspect_descriptor_from_source(&path, &source));

            assert_eq!(
                entry.metadata,
                HidCollectionMetadata {
                    model: Some(UsbId {
                        vid: 0x3302,
                        pid: 0x4322,
                    }),
                    descriptor: Some(HidDescriptorMetadata {
                        usage_page: 0xff00,
                        usage: 1,
                        input: HidReportMetadata {
                            bytes: 64,
                            ids: expected_input_ids,
                            ids_complete: true,
                        },
                        output: HidReportMetadata {
                            bytes: 16,
                            ids: expected_output_ids,
                            ids_complete: output_id.is_some(),
                        },
                        feature: HidReportMetadata {
                            bytes: 0,
                            ids: Vec::new(),
                            ids_complete: true,
                        },
                    }),
                    ..HidCollectionMetadata::default()
                }
            );
            if output_id.is_some() {
                assert!(entry.issues.is_empty());
            } else {
                assert_eq!(entry.issues, [HidMetadataIssue::ReportIds]);
            }
            assert_eq!(calls.desired_access, [0]);
            assert_eq!(calls.report_reads, 0);
            assert_eq!(calls.report_writes, 0);
        }
    }

    #[test]
    fn constant_only_ids_are_not_omitted_from_descriptor_evidence() {
        let source = SyntheticDescriptor {
            constant_input_id: Some(0xff),
            constant_output_id: Some(0x02),
            ..SyntheticDescriptor::default()
        };
        let (entry, calls) = super::super::probe::observe(|| inspect_synthetic(&source));
        let caps = entry.metadata.descriptor.unwrap();

        assert_eq!(caps.input.ids, [0x4b, 0xff]);
        assert_eq!(caps.output.ids, [0x02]);
        assert!(caps.input.ids_complete && caps.output.ids_complete);
        assert_eq!(calls.desired_access, [0]);
        assert_eq!(calls.report_reads, 0);
        assert_eq!(calls.report_writes, 0);
    }

    #[test]
    fn unexpected_report_id_status_preserves_known_ids_without_proving_completeness() {
        let source = SyntheticDescriptor {
            constant_input_id: Some(0xff),
            output_id: Some(0x02),
            failed_input_id: Some(0x4b),
            ..SyntheticDescriptor::default()
        };
        let (entry, calls) = super::super::probe::observe(|| inspect_synthetic(&source));
        let caps = entry.metadata.descriptor.unwrap();

        assert_eq!(caps.input.ids, [0x4b, 0xff]);
        assert!(!caps.input.ids_complete);
        assert_eq!(caps.output.ids, [0x02]);
        assert!(caps.output.ids_complete);
        assert_eq!(entry.issues, [HidMetadataIssue::ReportIds]);
        assert_eq!(calls.desired_access, [0]);
        assert_eq!(calls.report_reads, 0);
        assert_eq!(calls.report_writes, 0);
    }

    #[test]
    fn conflicting_parser_and_capability_evidence_preserves_ids_as_incomplete() {
        let source = SyntheticDescriptor {
            output_id: Some(0x03),
            capability_only_output_id: Some(0x4b),
            ..SyntheticDescriptor::default()
        };
        let (entry, calls) = super::super::probe::observe(|| inspect_synthetic(&source));
        let caps = entry.metadata.descriptor.unwrap();

        assert_eq!(caps.input.ids, [0x4b]);
        assert!(caps.input.ids_complete);
        assert_eq!(caps.output.ids, [0x03, 0x4b]);
        assert!(!caps.output.ids_complete);
        assert_eq!(entry.issues, [HidMetadataIssue::ReportIds]);
        assert_eq!(calls.desired_access, [0]);
        assert_eq!(calls.report_reads, 0);
        assert_eq!(calls.report_writes, 0);
    }

    #[test]
    fn missing_capability_evidence_does_not_prove_complete_report_ids() {
        let source = SyntheticDescriptor {
            output_id: Some(0x03),
            failed_output_caps: true,
            ..SyntheticDescriptor::default()
        };
        let (entry, calls) = super::super::probe::observe(|| inspect_synthetic(&source));
        let caps = entry.metadata.descriptor.unwrap();

        assert_eq!(caps.output.ids, [0x03]);
        assert!(!caps.output.ids_complete);
        assert_eq!(entry.issues, [HidMetadataIssue::ReportIds]);
        assert_eq!(calls.desired_access, [0]);
        assert_eq!(calls.report_reads, 0);
        assert_eq!(calls.report_writes, 0);
    }

    #[test]
    fn feature_only_collection_reports_feature_ids_without_report_io() {
        let source = SyntheticDescriptor {
            input_bytes: Some(0),
            output_bytes: Some(0),
            feature_bytes: 8,
            feature_id: Some(0x06),
            ..SyntheticDescriptor::default()
        };
        let (entry, calls) = super::super::probe::observe(|| inspect_synthetic(&source));
        let caps = entry.metadata.descriptor.unwrap();

        assert_eq!(
            caps.input,
            HidReportMetadata {
                bytes: 0,
                ids: Vec::new(),
                ids_complete: true,
            }
        );
        assert_eq!(
            caps.output,
            HidReportMetadata {
                bytes: 0,
                ids: Vec::new(),
                ids_complete: true,
            }
        );
        assert_eq!(
            caps.feature,
            HidReportMetadata {
                bytes: 8,
                ids: vec![0x06],
                ids_complete: true,
            }
        );
        assert!(entry.issues.is_empty());
        assert_eq!(calls.desired_access, [0]);
        assert_eq!(calls.report_reads, 0);
        assert_eq!(calls.report_writes, 0);
    }

    #[test]
    fn feature_report_conflict_preserves_ids_as_incomplete() {
        // Models the observed Windows 11 HidP_InitializeReportForID behavior
        // when Input caps exist alongside distinct Feature report IDs.
        let source = SyntheticDescriptor {
            input_bytes: Some(10),
            output_bytes: Some(0),
            feature_bytes: 257,
            feature_init_only_id: Some(0x04),
            feature_button_cap_id: Some(0x07),
            capability_only_feature_id: Some(0x02),
            ..SyntheticDescriptor::default()
        };
        let (entry, calls) = super::super::probe::observe(|| inspect_synthetic(&source));
        let caps = entry.metadata.descriptor.unwrap();

        assert_eq!(caps.input.ids, [0x4b]);
        assert!(caps.input.ids_complete);
        assert_eq!(caps.output.bytes, 0);
        assert_eq!(caps.feature.bytes, 257);
        assert_eq!(caps.feature.ids, [0x02, 0x04, 0x07]);
        assert!(!caps.feature.ids_complete);
        assert_eq!(entry.issues, [HidMetadataIssue::ReportIds]);
        assert_eq!(calls.desired_access, [0]);
        assert_eq!(calls.report_reads, 0);
        assert_eq!(calls.report_writes, 0);
    }

    #[test]
    fn feature_constant_only_id_and_failed_caps_are_handled_strictly() {
        let constant = SyntheticDescriptor {
            input_bytes: Some(0),
            output_bytes: Some(0),
            feature_bytes: 4,
            constant_feature_id: Some(0x09),
            ..SyntheticDescriptor::default()
        };
        let (entry, calls) = super::super::probe::observe(|| inspect_synthetic(&constant));
        let caps = entry.metadata.descriptor.unwrap();
        assert_eq!(caps.feature.ids, [0x09]);
        assert!(caps.feature.ids_complete);
        assert!(entry.issues.is_empty());
        assert_eq!(calls.desired_access, [0]);
        assert_eq!(calls.report_reads, 0);
        assert_eq!(calls.report_writes, 0);

        let failed = SyntheticDescriptor {
            input_bytes: Some(0),
            output_bytes: Some(0),
            feature_bytes: 8,
            feature_id: Some(0x06),
            failed_feature_caps: true,
            ..SyntheticDescriptor::default()
        };
        let (entry, calls) = super::super::probe::observe(|| inspect_synthetic(&failed));
        let caps = entry.metadata.descriptor.unwrap();
        assert_eq!(caps.feature.ids, [0x06]);
        assert!(!caps.feature.ids_complete);
        assert_eq!(entry.issues, [HidMetadataIssue::ReportIds]);
        assert_eq!(calls.desired_access, [0]);
        assert_eq!(calls.report_reads, 0);
        assert_eq!(calls.report_writes, 0);
    }

    fn inspect_synthetic(source: &SyntheticDescriptor) -> Entry {
        use std::os::windows::ffi::OsStrExt;

        let path = std::env::current_exe().unwrap();
        let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        inspect_descriptor_from_source(&path, source)
    }

    #[derive(Default)]
    struct SyntheticDescriptor {
        input_bytes: Option<u16>,
        output_bytes: Option<u16>,
        feature_bytes: u16,
        extra_input_id: Option<u8>,
        output_id: Option<u8>,
        capability_only_output_id: Option<u8>,
        constant_input_id: Option<u8>,
        constant_output_id: Option<u8>,
        failed_input_id: Option<u8>,
        failed_output_caps: bool,
        feature_id: Option<u8>,
        feature_init_only_id: Option<u8>,
        feature_button_cap_id: Option<u8>,
        capability_only_feature_id: Option<u8>,
        constant_feature_id: Option<u8>,
        failed_feature_caps: bool,
    }

    impl SyntheticDescriptor {
        fn input_len(&self) -> u16 {
            self.input_bytes.unwrap_or(64)
        }

        fn output_len(&self) -> u16 {
            self.output_bytes.unwrap_or(16)
        }
    }

    impl DescriptorSource for SyntheticDescriptor {
        type Preparsed = ();

        fn attributes(&self, _: &Handle) -> Option<UsbId> {
            Some(UsbId {
                vid: 0x3302,
                pid: 0x4322,
            })
        }

        fn preparsed(&self, _: &Handle) -> Option<Self::Preparsed> {
            Some(())
        }

        fn caps(&self, _: &Self::Preparsed) -> Option<HIDP_CAPS> {
            let input_len = self.input_len();
            let output_len = self.output_len();
            Some(HIDP_CAPS {
                UsagePage: 0xff00,
                Usage: 1,
                InputReportByteLength: input_len,
                OutputReportByteLength: output_len,
                FeatureReportByteLength: self.feature_bytes,
                NumberInputButtonCaps: if input_len == 0 {
                    0
                } else {
                    1 + u16::from(self.extra_input_id.is_some())
                },
                NumberInputValueCaps: u16::from(input_len != 0),
                NumberOutputButtonCaps: 0,
                NumberOutputValueCaps: if output_len == 0 {
                    0
                } else {
                    u16::from(self.output_id.is_some())
                        + u16::from(self.capability_only_output_id.is_some())
                },
                NumberFeatureButtonCaps: u16::from(self.feature_button_cap_id.is_some()),
                NumberFeatureValueCaps: u16::from(self.feature_id.is_some())
                    + u16::from(self.capability_only_feature_id.is_some()),
                ..HIDP_CAPS::default()
            })
        }

        fn initialize_for_id(
            &self,
            _: &Self::Preparsed,
            direction: HIDP_REPORT_TYPE,
            id: u8,
            scratch: &mut [u8],
        ) -> NTSTATUS {
            use windows_sys::Win32::Devices::HumanInterfaceDevice::HIDP_STATUS_INVALID_PREPARSED_DATA;

            assert!(scratch.iter().all(|&byte| byte == 0));
            let present = if direction == HidP_Input {
                assert_eq!(scratch.len(), usize::from(self.input_len()));
                if self.failed_input_id == Some(id) {
                    return HIDP_STATUS_INVALID_PREPARSED_DATA;
                }
                id == 0x4b || self.extra_input_id == Some(id) || self.constant_input_id == Some(id)
            } else if direction == HidP_Output {
                assert_eq!(scratch.len(), usize::from(self.output_len()));
                self.output_id == Some(id) || self.constant_output_id == Some(id)
            } else {
                assert_eq!(direction, HidP_Feature);
                assert_eq!(scratch.len(), usize::from(self.feature_bytes));
                self.feature_id == Some(id)
                    || self.feature_init_only_id == Some(id)
                    || self.constant_feature_id == Some(id)
            };
            if present {
                scratch[0] = id;
                HIDP_STATUS_SUCCESS
            } else {
                HIDP_STATUS_REPORT_DOES_NOT_EXIST
            }
        }

        fn button_caps(
            &self,
            _: &Self::Preparsed,
            direction: HIDP_REPORT_TYPE,
            caps: &mut [HIDP_BUTTON_CAPS],
        ) -> bool {
            if direction == HidP_Feature {
                if let Some(id) = self.feature_button_cap_id {
                    caps[0].ReportID = id;
                }
                return true;
            }
            assert_eq!(direction, HidP_Input);
            caps[0].ReportID = 0x4b;
            if let Some(id) = self.extra_input_id {
                caps[1].ReportID = id;
            }
            true
        }

        fn value_caps(
            &self,
            _: &Self::Preparsed,
            direction: HIDP_REPORT_TYPE,
            caps: &mut [HIDP_VALUE_CAPS],
        ) -> bool {
            if direction == HidP_Input {
                caps[0].ReportID = 0x4b;
            } else if direction == HidP_Output {
                if self.failed_output_caps {
                    return false;
                }
                let ids = [self.output_id, self.capability_only_output_id]
                    .into_iter()
                    .flatten();
                for (cap, id) in caps.iter_mut().zip(ids) {
                    cap.ReportID = id;
                }
            } else {
                assert_eq!(direction, HidP_Feature);
                if self.failed_feature_caps {
                    return false;
                }
                let ids = [self.feature_id, self.capability_only_feature_id]
                    .into_iter()
                    .flatten();
                for (cap, id) in caps.iter_mut().zip(ids) {
                    cap.ReportID = id;
                }
            }
            true
        }
    }

    #[test]
    fn usb_interface_evidence_requires_a_matching_physical_parent() {
        let model = UsbId {
            vid: 0x3302,
            pid: 0x4322,
        };
        let usb = BTreeMap::from([
            (10, vec![r"USB\VID_3302&PID_4322".into()]),
            (20, vec![r"USB\VID_9999&PID_4322".into()]),
            (50, vec![r"USB\VID_8087&PID_0026".into()]),
        ]);
        let parents = |node| match node {
            12 => Some(11),
            11 | 14 => Some(10),
            16 => Some(15),
            15 => Some(10),
            22 => Some(21),
            21 => Some(20),
            33 => Some(32),
            32 => Some(31),
            31 => Some(10),
            43 => Some(42),
            42 => Some(41),
            41 => Some(50),
            61 => Some(60),
            _ => None,
        };
        let ids = |node| match node {
            11 | 21 => vec![r"usb\vid_3302&pid_4322&mi_04".into()],
            15 => vec![
                r"usb\vid_3302&pid_4322&mi_01".into(),
                r"usb\vid_3302&pid_4322&mi_02".into(),
            ],
            31 => vec![r"usb\vid_3302&pid_4322&mi_00".into()],
            41 => vec![r"BTHLE\dev".into()],
            60 => vec![r"ACPI\device".into()],
            _ => Vec::new(),
        };

        assert_eq!(
            usb_parent_evidence(12, model, &usb, parents, ids),
            (true, Some(4), HidParentKind::UsbComposite)
        );
        assert_eq!(
            usb_parent_evidence(14, model, &usb, parents, ids),
            (true, None, HidParentKind::UsbDirect)
        );
        assert_eq!(
            usb_parent_evidence(16, model, &usb, parents, ids),
            (true, None, HidParentKind::UsbComposite)
        );
        assert_eq!(
            usb_parent_evidence(22, model, &usb, parents, ids),
            (false, None, HidParentKind::Unproven)
        );
        assert_eq!(
            usb_parent_evidence(33, model, &usb, parents, ids),
            (false, None, HidParentKind::UsbDeeper)
        );
        assert_eq!(
            usb_parent_evidence(43, model, &usb, parents, ids),
            (false, None, HidParentKind::Bluetooth)
        );
        assert_eq!(
            usb_parent_evidence(61, model, &usb, parents, ids),
            (false, None, HidParentKind::Acpi)
        );
    }

    #[test]
    fn unavailable_descriptor_retains_a_row_without_opening_report_access() {
        use std::os::windows::ffi::OsStrExt;

        let path = std::env::current_exe().unwrap();
        let path = path
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>();
        let (entry, calls) = super::super::probe::observe(|| inspect_descriptor(&path));

        assert!(entry.metadata.model.is_none());
        assert!(entry.metadata.descriptor.is_none());
        assert_eq!(
            entry.issues,
            [HidMetadataIssue::Attributes, HidMetadataIssue::Descriptor]
        );
        assert_eq!(calls.desired_access, [0]);
        assert_eq!(calls.report_reads, 0);
        assert_eq!(calls.report_writes, 0);
    }

    #[test]
    fn duplicate_model_and_collection_metadata_are_grouped_in_stable_order() {
        let first = HidCollectionMetadata {
            model: Some(UsbId {
                vid: 0x0001,
                pid: 0x4322,
            }),
            ..HidCollectionMetadata::default()
        };
        let second = HidCollectionMetadata {
            model: Some(UsbId {
                vid: 0x0002,
                pid: 0x4322,
            }),
            ..HidCollectionMetadata::default()
        };
        let mut groups = BTreeMap::new();
        for (metadata, issues) in [
            (second.clone(), vec![HidMetadataIssue::Descriptor]),
            (first.clone(), Vec::new()),
            (second.clone(), vec![HidMetadataIssue::OpenDescriptor]),
        ] {
            group_entry(&mut groups, Entry { metadata, issues });
        }
        let groups = finish_groups(groups);
        assert_eq!(
            [&groups[0].metadata, &groups[1].metadata],
            [&first, &second]
        );
        assert_eq!([groups[0].count, groups[1].count], [1, 2]);
        assert_eq!(
            groups[1].issues,
            [
                HidMetadataIssue::OpenDescriptor,
                HidMetadataIssue::Descriptor
            ]
        );
    }

    #[test]
    #[ignore = "enumerates present local Windows HID metadata; run explicitly"]
    fn connected_hid_metadata_uses_only_zero_access_description_handles() {
        let (result, calls) = super::super::probe::observe(list_hid_collections);
        let groups = result.unwrap();
        assert!(calls.desired_access.iter().all(|&mask| mask == 0));
        assert_eq!(calls.report_reads, 0);
        assert_eq!(calls.report_writes, 0);
        let collections = groups.iter().map(|group| group.count).sum::<usize>();
        assert!(collections >= calls.desired_access.len());
        let known = groups
            .iter()
            .filter(|group| group.metadata.descriptor.is_some())
            .map(|group| group.count)
            .sum::<usize>();
        println!(
            "HID collections: {collections}, groups: {}, zero-access opens: {}, parsed descriptors: {known}, report reads: {}, report writes: {}",
            groups.len(),
            calls.desired_access.len(),
            calls.report_reads,
            calls.report_writes
        );
    }
}
