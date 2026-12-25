use std::{
    ffi::OsString,
    io::{self, Write},
};

use rigpanel_devices::{
    HidCollectionMetadata, HidListError, HidMetadataGroup, HidMetadataIssue, HidReportMetadata,
    list_hid_collections,
};
use rigpanel_plugin_api::{Connection, ExternalMatch, HidCollectionSpec};

pub(super) fn run(args: &[OsString]) -> Result<(), String> {
    match args {
        [cmd] if cmd == "list" => list(false),
        [cmd, flag] if cmd == "list" && flag == "--toml" => list(true),
        _ => Err("用法：rigpanel-cli hid list [--toml]".into()),
    }
}

fn list(toml: bool) -> Result<(), String> {
    let groups = list_hid_collections().map_err(|error| match error {
        HidListError::UnsupportedPlatform => "HID 集合枚举仅支持 Windows".into(),
        error => format!("HID 集合枚举失败：{error}"),
    })?;
    write_list(
        &groups,
        toml,
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
    )
    .map_err(|_| "无法输出 HID 集合清单".into())
}

fn write_list(
    groups: &[HidMetadataGroup],
    toml: bool,
    out: &mut impl Write,
    err: &mut impl Write,
) -> io::Result<()> {
    if groups.is_empty() {
        let message = "未发现 HID 集合。";
        if toml {
            let _ = writeln!(err, "{message}");
            return Ok(());
        }
        return writeln!(out, "{message}");
    }
    let mut has_fragment = false;
    for group in groups {
        let omission = if toml {
            match manifest_fragment(&group.metadata) {
                Ok((model, hid)) => {
                    if has_fragment {
                        writeln!(out)?;
                    }
                    write_fragment(out, group.count, model, hid)?;
                    has_fragment = true;
                    None
                }
                Err(reason) => Some(reason),
            }
        } else {
            writeln!(out, "{}", metadata_line(group))?;
            None
        };
        if omission.is_some() || !group.issues.is_empty() {
            let mut line = metadata_line(group);
            if let Some(reason) = omission {
                line.push_str(" | 不生成 TOML：");
                line.push_str(reason);
            }
            for issue in &group.issues {
                line.push_str(" | ");
                line.push_str(issue_text(*issue));
            }
            let _ = writeln!(err, "{line}");
        }
    }
    Ok(())
}

fn manifest_fragment(
    metadata: &HidCollectionMetadata,
) -> Result<(ExternalMatch, HidCollectionSpec), &'static str> {
    let model = metadata.model.ok_or("VID/PID 未知")?;
    if !metadata.usb {
        return Err("USB 父链未证实");
    }
    let interface = metadata.interface_number.ok_or("接口号未知")?;
    let descriptor = metadata.descriptor.as_ref().ok_or("报告描述符不可用")?;
    if descriptor.input.bytes == 0 || descriptor.output.bytes == 0 {
        return Err("缺少双向报告");
    }
    fn single_id(report: &HidReportMetadata) -> Result<u8, &'static str> {
        match report.ids.as_slice() {
            [id] if report.ids_complete => Ok(*id),
            [_, _, ..] => Err("存在多个报告 ID"),
            _ => Err("报告 ID 未证实"),
        }
    }
    let model = ExternalMatch {
        vid: model.vid,
        pid: model.pid,
        connection: Connection::Usb,
    };
    let hid = HidCollectionSpec {
        interface,
        usage_page: descriptor.usage_page,
        usage: descriptor.usage,
        input_bytes: descriptor.input.bytes,
        output_bytes: descriptor.output.bytes,
        input_report_id: single_id(&descriptor.input)?,
        output_report_id: single_id(&descriptor.output)?,
    };
    model.validate().map_err(|_| "VID/PID 不符合清单约束")?;
    hid.validate().map_err(|_| "用途或报告长度不符合清单约束")?;
    Ok((model, hid))
}

fn write_fragment(
    out: &mut impl Write,
    count: usize,
    model: ExternalMatch,
    hid: HidCollectionSpec,
) -> io::Result<()> {
    writeln!(
        out,
        "# 集合数量 = {count}\n\
         [match]\nvid = 0x{:04X}\npid = 0x{:04X}\nconnection = \"usb\"\n\n\
         [hid]\ninterface = {}\nusage_page = 0x{:04X}\nusage = 0x{:04X}\n\
         input_bytes = {}\noutput_bytes = {}\ninput_report_id = 0x{:02X}\noutput_report_id = 0x{:02X}",
        model.vid,
        model.pid,
        hid.interface,
        hid.usage_page,
        hid.usage,
        hid.input_bytes,
        hid.output_bytes,
        hid.input_report_id,
        hid.output_report_id,
    )
}

fn metadata_line(group: &HidMetadataGroup) -> String {
    let metadata = &group.metadata;
    let model = metadata.model.map_or_else(
        || "VID=未知 PID=未知".into(),
        |id| format!("VID=0x{:04X} PID=0x{:04X}", id.vid, id.pid),
    );
    let connection = if metadata.usb { "usb" } else { "未知" };
    let interface = metadata
        .interface_number
        .map_or_else(|| "未知".into(), |n| n.to_string());
    let descriptor = metadata.descriptor.as_ref().map_or_else(
        || "UsagePage=未知 Usage=未知 | Input=未知 | Output=未知".into(),
        |caps| {
            format!(
                "UsagePage=0x{:04X} Usage=0x{:04X} | Input={} | Output={}",
                caps.usage_page,
                caps.usage,
                report_text(&caps.input),
                report_text(&caps.output),
            )
        },
    );
    format!(
        "{model} | connection={connection} | interface={interface} | {descriptor} | 集合数量={}",
        group.count,
    )
}

fn report_text(report: &HidReportMetadata) -> String {
    if report.bytes == 0 {
        return "0 字节，报告缺席".into();
    }
    let ids = if report.ids.is_empty() {
        "未知".into()
    } else {
        let ids = report
            .ids
            .iter()
            .map(|id| format!("0x{id:02X}"))
            .collect::<Vec<_>>()
            .join(", ");
        if report.ids_complete {
            format!("[{ids}]")
        } else {
            format!("[{ids}]（可能不全）")
        }
    };
    format!("{} 字节，ID={ids}", report.bytes)
}

fn issue_text(issue: HidMetadataIssue) -> &'static str {
    match issue {
        HidMetadataIssue::InterfaceDetail => "Windows HID 集合详情不可用",
        HidMetadataIssue::OpenDescriptor => "无法打开零访问权限的描述符句柄",
        HidMetadataIssue::Attributes => "Windows HID 属性不可用",
        HidMetadataIssue::Descriptor => "Windows HID 预解析描述符不可用",
        HidMetadataIssue::ReportIds => "Windows HID 报告 ID 证据不完整",
    }
}

#[cfg(test)]
mod tests {
    use rigpanel_devices::{
        HidCollectionMetadata, HidDescriptorMetadata, HidMetadataGroup, HidReportMetadata, UsbId,
    };

    use super::*;

    fn complete_collection() -> HidMetadataGroup {
        HidMetadataGroup {
            metadata: HidCollectionMetadata {
                model: Some(UsbId {
                    vid: 0x3302,
                    pid: 0x4322,
                }),
                usb: true,
                interface_number: Some(4),
                descriptor: Some(HidDescriptorMetadata {
                    usage_page: 0xff00,
                    usage: 0x01,
                    input: HidReportMetadata {
                        bytes: 64,
                        ids: vec![0x4b],
                        ids_complete: true,
                    },
                    output: HidReportMetadata {
                        bytes: 64,
                        ids: vec![0x4b],
                        ids_complete: true,
                    },
                }),
            },
            count: 2,
            issues: Vec::new(),
        }
    }

    #[test]
    fn complete_usb_evidence_produces_an_independent_manifest_fragment() {
        use rigpanel_plugin_package::loader::{PackageFormat, parse};

        let mut out = Vec::new();
        let mut err = Vec::new();
        write_list(&[complete_collection()], true, &mut out, &mut err).unwrap();
        let fragment = String::from_utf8(out).unwrap();
        assert_eq!(
            fragment,
            "# 集合数量 = 2\n[match]\nvid = 0x3302\npid = 0x4322\nconnection = \"usb\"\n\n[hid]\ninterface = 4\nusage_page = 0xFF00\nusage = 0x0001\ninput_bytes = 64\noutput_bytes = 64\ninput_report_id = 0x4B\noutput_report_id = 0x4B\n"
        );
        assert!(err.is_empty());

        let demo = include_str!("../../../plugins/examples/pureaural-demo.rgp.luau");
        let (header, _) = demo.split_once("[match]").unwrap();
        let package = format!("{header}{fragment}]]\nreturn {{}}\n");
        let parsed = parse(PackageFormat::SingleFile, package.as_bytes()).unwrap();
        assert_eq!(parsed.manifest().matches.connection, Connection::Usb);
        assert_eq!(parsed.manifest().hid.input_report_id, 0x4b);
    }

    #[test]
    fn incomplete_evidence_is_reported_without_any_unverified_fragment() {
        let mut no_usb = complete_collection();
        no_usb.metadata.usb = false;
        let mut no_interface = complete_collection();
        no_interface.metadata.interface_number = None;
        let mut one_way = complete_collection();
        let caps = one_way.metadata.descriptor.as_mut().unwrap();
        caps.output.bytes = 0;
        caps.output.ids.clear();
        let mut multiple = complete_collection();
        multiple
            .metadata
            .descriptor
            .as_mut()
            .unwrap()
            .input
            .ids
            .push(0x4c);
        let mut unknown = complete_collection();
        unknown
            .metadata
            .descriptor
            .as_mut()
            .unwrap()
            .input
            .ids_complete = false;
        let mut failed = complete_collection();
        failed.metadata.descriptor = None;
        failed.issues = vec![HidMetadataIssue::Descriptor];
        let mut oversized = complete_collection();
        oversized.metadata.descriptor.as_mut().unwrap().output.bytes = 4097;

        let mut out = Vec::new();
        let mut err = Vec::new();
        write_list(
            &[
                no_usb,
                no_interface,
                one_way,
                multiple,
                unknown,
                failed,
                oversized,
            ],
            true,
            &mut out,
            &mut err,
        )
        .unwrap();
        assert!(out.is_empty());
        let err = String::from_utf8(err).unwrap();
        for text in [
            "USB 父链未证实",
            "interface=未知",
            "接口号未知",
            "Output=0 字节，报告缺席",
            "缺少双向报告",
            "Input=64 字节，ID=[0x4B, 0x4C]",
            "存在多个报告 ID",
            "报告 ID 未证实",
            "UsagePage=未知 Usage=未知 | Input=未知 | Output=未知",
            "Windows HID 预解析描述符不可用",
            "用途或报告长度不符合清单约束",
        ] {
            assert!(err.contains(text), "{text}");
        }
    }

    #[test]
    fn closed_stderr_cannot_turn_completed_empty_fragment_output_into_failure() {
        struct Closed;

        impl Write for Closed {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let mut incomplete = complete_collection();
        incomplete.metadata.interface_number = None;
        assert!(write_list(&[], true, &mut io::sink(), &mut Closed).is_ok());
        assert!(write_list(&[incomplete], true, &mut io::sink(), &mut Closed).is_ok());
    }
}
