use super::*;

const TYPES: &[u8] = include_bytes!("../../../../docs/rigpanel.d.luau");

impl Manager {
    pub(super) fn create_template(
        &self,
        request: &TemplateRequest,
    ) -> Result<PathBuf, ManagementError> {
        if request.device_name.trim().is_empty()
            || request.device_name.len() > 128
            || request.device_name.chars().any(char::is_control)
            || request.vendor_id == 0
        {
            return Err(ManagementError::InvalidTemplate);
        }
        let _directory = controls::lock_plugin_management(&self.grants)?;
        self.ensure_directory()?;
        let scan = self.scan()?;
        let stem = format!(
            "local.usb-{:04x}-{:04x}",
            request.vendor_id, request.product_id
        );
        for number in 1..=128 {
            let id = if number == 1 {
                stem.clone()
            } else {
                format!("{stem}-{number}")
            };
            if !matches!(current_package(&scan, &id), Ok(None)) {
                continue;
            }
            let destination = self.plugins.join(format!("{id}.rgp.luau"));
            match fs::symlink_metadata(&destination) {
                Ok(_) => continue,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(_) => return Err(ManagementError::SaveTemplate),
            }
            let source = source(request, &id)?;
            let package = loader::parse(PackageFormat::SingleFile, source.as_bytes())?;
            if !scan.allows_change(None, &package) {
                return Err(LoadError::PackageTooLarge.into());
            }
            ensure_types(&self.plugins)?;
            write_new(&self.plugins, &destination, source.as_bytes())?;
            return Ok(destination);
        }
        Err(ManagementError::SaveTemplate)
    }
}

fn ensure_types(directory: &Path) -> Result<(), ManagementError> {
    let path = directory.join("rigpanel.d.luau");
    match fs::symlink_metadata(&path) {
        Ok(metadata) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if metadata.file_attributes() & 0x0400 != 0 {
                    return Err(ManagementError::SaveTemplate);
                }
            }
            if metadata.is_file() {
                Ok(())
            } else {
                Err(ManagementError::SaveTemplate)
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => write_new(directory, &path, TYPES),
        Err(_) => Err(ManagementError::SaveTemplate),
    }
}

fn write_new(directory: &Path, target: &Path, bytes: &[u8]) -> Result<(), ManagementError> {
    let error = ManagementError::SaveTemplate;
    let mut output = tempfile::NamedTempFile::new_in(directory).map_err(|_| error)?;
    output
        .write_all(bytes)
        .and_then(|()| output.as_file().sync_all())
        .map_err(|_| error)?;
    output.persist_noclobber(target).map_err(|_| error)?;
    Ok(())
}

fn source(request: &TemplateRequest, id: &str) -> Result<String, ManagementError> {
    let name = serde_json::to_string(request.device_name.trim())
        .map_err(|_| ManagementError::InvalidTemplate)?;
    let category = match request.category {
        DeviceCategory::DacAmp => "dac_amp",
        DeviceCategory::AudioBox => "audio_box",
        DeviceCategory::Mouse => "mouse",
        DeviceCategory::Keyboard => "keyboard",
    };
    let power = match request.power_source {
        PowerSource::WiredOnly => "wired_only",
        PowerSource::Battery => "battery",
    };
    Ok(format!(
        r#"--[[rigpanel
schema_version = 2
grant_version = 1
version = "0.1.0"
plugin_id = "{id}"
device = {name}
short_name = {name}
category = "{category}"
power_source = "{power}"

# Complete the capabilities from the device's verified protocol.
capabilities = [
  {{ id = "device.firmware_version", type = "firmware_version", access = "read", readback = "exact" }},
]

[match]
vid = 0x{vid:04x}
pid = 0x{pid:04x}
connection = "usb"

[hid]
# Placeholder values. Fill these in from the actual HID control collection.
interface = 0
usage_page = 0xff00
usage = 1
input_bytes = 1
output_bytes = 1
input_report_id = 0
output_report_id = 0
]]
--!strict
-- Implement read and encode for the declared capabilities using offline fixtures.
local plugin: RigPanelPlugin = {{
    read = function(_hid, _capability)
        return rigpanel.err("unsupported_capability")
    end,
    encode = function(_capability, _value, _context)
        return rigpanel.err("unsupported_capability")
    end,
}}

return plugin
"#,
        vid = request.vendor_id,
        pid = request.product_id,
    ))
}
