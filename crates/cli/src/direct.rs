use rigpanel_platform::{
    GrantClass, PlatformContext, SettingKey,
    plugin_management::{
        DirectGrantPreview, PluginPermissions, preview_direct_grant_with,
        set_direct_permissions_with,
    },
};
use std::io::{self, BufRead, IsTerminal, Write};

const SCOPES: &str =
    "直通操作类别为 inspect,read,adjust,onboard。adjust 和 onboard 必须同时选 read。";

fn permissions(csv: &str) -> Result<PluginPermissions, String> {
    let mut permissions = PluginPermissions::default();
    for name in csv.split(',') {
        let flag = match name {
            "inspect" => &mut permissions.inspect,
            "read" => &mut permissions.settings.read,
            "adjust" => &mut permissions.settings.adjust,
            "onboard" => &mut permissions.settings.onboard,
            _ => return Err(SCOPES.into()),
        };
        if *flag {
            return Err("操作类别不可重复".into());
        }
        *flag = true;
    }
    if (permissions.settings.adjust || permissions.settings.onboard) && !permissions.settings.read {
        return Err(SCOPES.into());
    }
    Ok(permissions)
}

fn confirm(mut input: impl BufRead) -> Result<(), String> {
    // A bounded read accepts either native CRLF or LF. Any other input,
    // including EOF before a complete line, cancels the grant.
    let mut answer = [0; 8];
    for index in 0..answer.len() {
        if input.read_exact(&mut answer[index..=index]).is_err() {
            break;
        }
        if answer[index] == b'\n' {
            if matches!(&answer[..=index], b"DIRECT\n" | b"DIRECT\r\n") {
                return Ok(());
            }
            break;
        }
    }
    Err("已取消直通授权".into())
}

fn describe(
    mut output: impl Write,
    preview: &DirectGrantPreview,
    operations: PluginPermissions,
) -> io::Result<()> {
    let plugin = &preview.plugin;
    let hid = plugin.hid;
    writeln!(output, "社区直通授权")?;
    writeln!(output, "插件 {} · {}", plugin.plugin_id, plugin.name)?;
    if plugin.all_matches.len() > 1 {
        let targets = plugin
            .all_matches
            .iter()
            .map(|item| {
                format!(
                    "{:04X}:{:04X} ({})",
                    item.vid,
                    item.pid,
                    rigpanel_presentation::connection_label(item.connection)
                )
            })
            .collect::<Vec<_>>()
            .join(" / ");
        writeln!(
            output,
            "VID:PID {targets} · MI_{:02X} · UsagePage {:04X} · Usage {:04X}",
            hid.interface, hid.usage_page, hid.usage
        )?;
    } else {
        writeln!(
            output,
            "VID:PID {:04X}:{:04X} ({}) · MI_{:02X} · UsagePage {:04X} · Usage {:04X}",
            plugin.vendor_id,
            plugin.product_id,
            rigpanel_presentation::connection_label(plugin.connection),
            hid.interface,
            hid.usage_page,
            hid.usage
        )?;
    }
    writeln!(
        output,
        "输入 Report ID 0x{:02X} · {} 字节；输出 Report ID 0x{:02X} · {} 字节",
        hid.input_report_id, hid.input_bytes, hid.output_report_id, hid.output_bytes,
    )?;
    writeln!(output, "SHA-256 {}", plugin.content_sha256)?;
    if operations.inspect {
        writeln!(output, "固定检查 · device.firmware_version")?;
    }
    if operations.settings.read {
        let settings = preview
            .settings
            .iter()
            .map(|s| (s.capability.as_str().into(), s.write));
        let custom = preview.custom_settings.iter().map(|s| {
            let key = SettingKey::Custom(s.key.clone());
            (format!("{} ({})", s.label, key.luau_name()), s.write)
        });
        for (label, grant) in settings.chain(custom) {
            let write = match grant {
                Some(GrantClass::Adjust) if operations.settings.adjust => " + adjust",
                Some(GrantClass::Onboard) if operations.settings.onboard => " + onboard",
                _ => "",
            };
            writeln!(output, "{label} · read{write}")?;
        }
    }
    writeln!(
        output,
        "即使只是读取，hid.query 和 hid.try_query 也会发送输出报告，可能改变设备设置或板载状态。Luau 插件解释命令与回复。具有读取许可时，桌面进入设备设置页会自动读取。"
    )?;
    write!(output, "输入 DIRECT 后按回车确认：")?;
    output.flush()
}

pub(super) fn grant(
    ctx: &PlatformContext,
    id: &str,
    sha256: &str,
    csv: &str,
) -> Result<(), String> {
    let input = io::stdin();
    let output = io::stdout();
    if !input.is_terminal() || !output.is_terminal() {
        return Err("直通授权只接受交互终端，不能通过管道或重定向确认".into());
    }
    let operations = permissions(csv)?;
    let preview = preview_direct_grant_with(ctx, id, sha256).map_err(|error| error.to_string())?;
    let available = preview.available;
    if (operations.inspect && !available.inspect)
        || (operations.settings.read && !available.settings.read)
        || (operations.settings.adjust && !available.settings.adjust)
        || (operations.settings.onboard && !available.settings.onboard)
    {
        return Err("这个插件未声明所选的直通操作".into());
    }
    describe(output.lock(), &preview, operations).map_err(|_| "无法显示直通授权信息")?;
    confirm(input.lock())?;
    set_direct_permissions_with(ctx, &preview, operations).map_err(|error| error.to_string())?;
    println!("已保存社区直通授权");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consent_is_exact_and_unterminated_or_cancelled_input_cannot_confirm() {
        for cancelled in [
            &b""[..],
            b"DIRECT",
            b"direct\r\n",
            b"DIRECT \n",
            b"\r\n",
            b"cancel\nDIRECT\n",
        ] {
            assert!(confirm(cancelled).is_err());
        }
        assert!(confirm(&b"DIRECT\n"[..]).is_ok());
        assert!(confirm(&b"DIRECT\r\n"[..]).is_ok());
    }

    #[test]
    fn operation_set_is_exact_and_requires_read_for_writes() {
        let selected = permissions("read,onboard").unwrap();
        assert!(selected.settings.read && selected.settings.onboard);
        assert!(!selected.inspect && !selected.settings.adjust);
        for invalid in ["", "onboard", "inspect,adjust", "read,read", "read, adjust"] {
            assert!(permissions(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn describe_lists_all_matches_for_dual_mode_plugin() {
        use rigpanel_platform::{
            Connection, ControlPermissions, ExternalMatch, HidCollectionSpec,
            plugin_management::PluginInfo,
        };
        let preview = DirectGrantPreview::fixture(
            PluginInfo {
                name: "ATK F1 EXTREME 2.0".into(),
                plugin_id: "example.atk-f1-extreme-demo".into(),
                distribution_version: "0.1.0".into(),
                vendor_id: 0x373B,
                product_id: 0x11E3,
                connection: Connection::Usb,
                all_matches: vec![
                    ExternalMatch::new(0x373B, 0x11D8, Connection::Wireless24g),
                    ExternalMatch::new(0x373B, 0x11E3, Connection::Usb),
                ],
                hid: HidCollectionSpec {
                    interface: 1,
                    usage_page: 0xFF02,
                    usage: 2,
                    input_bytes: 17,
                    output_bytes: 17,
                    input_report_id: 8,
                    output_report_id: 8,
                },
                capabilities: Vec::new(),
                custom_setting_labels: Vec::new(),
                content_sha256: "a".repeat(64),
            },
            PluginPermissions {
                inspect: true,
                settings: ControlPermissions {
                    read: true,
                    adjust: false,
                    onboard: true,
                },
                background_battery: false,
            },
            PluginPermissions::default(),
            Vec::new(),
            Vec::new(),
        );
        let mut buf = Vec::new();
        describe(&mut buf, &preview, permissions("read").unwrap()).unwrap();
        let text = String::from_utf8(buf).unwrap();
        assert!(text.contains("373B:11D8 (2.4G 无线) / 373B:11E3 (USB)"));
    }
}
