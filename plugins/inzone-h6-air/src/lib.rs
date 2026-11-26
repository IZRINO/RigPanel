use rigpanel_plugin_api::{BundledPlugin, Manifest, UsbId};

pub const PLUGIN: BundledPlugin = BundledPlugin {
    manifest: Manifest {
        id: "sony.inzone-h6-air",
        name: "H6 Air · 音频端点检查",
        device: "Sony INZONE H6 Air",
        connection: "USB Type-C 音频盒",
        usb: UsbId {
            vid: 0x054c,
            pid: 0x0fc0,
        },
        grant_version: 1,
    },
    inspect: inspect_endpoints,
};

fn inspect_endpoints() -> Result<String, String> {
    let boxes = rigpanel_devices::discover(&[PLUGIN.manifest.usb])
        .map_err(|_| "Windows 设备枚举失败".to_owned())?;
    if boxes.is_empty() {
        return Err("USB 音频盒未连接".into());
    }
    let rows: Vec<_> = boxes
        .iter()
        .take(16)
        .enumerate()
        .map(|(i, b)| match b.endpoints {
            Some(e) => format!("音频盒 {}：播放 {}，录音 {}", i + 1, e.playback, e.capture),
            None => format!("音频盒 {}：端点状态未知", i + 1),
        })
        .collect();
    let truncated = if boxes.len() > rows.len() {
        "（仅列前 16 个）"
    } else {
        ""
    };
    Ok(format!(
        "{}{}。端点已枚举不等于能够出声。",
        rows.join("；"),
        truncated
    ))
}
