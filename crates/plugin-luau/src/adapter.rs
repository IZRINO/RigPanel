use crate::diagnostics::DiagnosticCollector;
use crate::loader::Package;
use crate::runtime::{self, Context, HidCall, Runtime};
use crate::transport::{HidTransport, MockHidTransport, hid_error};
use mlua::Value as LuaValue;
use rigpanel_plugin_api::{
    CanonicalPatch, CapabilityError, CapabilityId, DeviceControl, ExternalManifest,
    FirmwareVersion, Inspection, Observation, ObservedState, Operation, Setting, Value,
    ValueSpecView,
};
use std::time::Instant;

const FIRMWARE: CapabilityId = CapabilityId::DeviceFirmwareVersion;

/// One supervised operation on a verified device session, or an offline
/// operation on a mock session. The platform authorizes and owns the binding.
pub struct LuauControl<T: HidTransport> {
    manifest: ExternalManifest,
    runtime: Runtime,
    transport: T,
    binding: [u64; 8],
    firmware: Option<FirmwareVersion>,
    write_supported: bool,
    reads: Vec<(CapabilityId, Option<Context>)>,
    prepared: Option<PreparedWrite>,
}

struct PreparedWrite {
    setting: Setting,
    frames: Vec<Vec<u8>>,
}

impl<T: HidTransport> LuauControl<T> {
    pub fn new(
        package: &Package,
        transport: T,
        deadline: Instant,
    ) -> Result<Self, CapabilityError> {
        Self::initialize(package, transport, deadline, None)
    }

    fn initialize(
        package: &Package,
        transport: T,
        deadline: Instant,
        diagnostics: Option<DiagnosticCollector>,
    ) -> Result<Self, CapabilityError> {
        package.manifest().validate()?;
        Ok(Self {
            manifest: package.manifest().clone(),
            runtime: Runtime::new(
                package.source(),
                package.source_layout(),
                deadline,
                diagnostics,
            )?,
            binding: transport.binding(),
            transport,
            firmware: None,
            write_supported: false,
            reads: Vec::new(),
            prepared: None,
        })
    }

    pub fn into_transport(self) -> T {
        self.transport
    }

    pub fn inspect(&mut self) -> Result<Inspection, CapabilityError> {
        self.manifest
            .view()
            .required_grant(FIRMWARE, Operation::Read)?;
        let value = if let Some(inspect) = &self.runtime.inspect {
            self.prepared = None;
            self.check_target()?;
            self.transport.begin_read(FIRMWARE);
            let access = self.read_access(FIRMWARE);
            let value: LuaValue =
                self.runtime
                    .call_with_hid(&mut self.transport, access, inspect, |hid| hid)?;
            let value = Value::FirmwareVersion(
                runtime::read_text(value).map_err(|_| CapabilityError::InvalidResponse)?,
            );
            self.validate_readback(FIRMWARE, &value, None)?;
            self.firmware = Some(
                FirmwareVersion::try_from(&value).map_err(|_| CapabilityError::InvalidResponse)?,
            );
            value
        } else {
            self.read_value(FIRMWARE)?
        };
        Ok(Inspection {
            total: 1,
            observations: vec![ObservedState {
                capability: FIRMWARE,
                selector: None,
                result: Observation::Known(value),
            }],
        })
    }

    /// Canonical return value, including the read-only firmware inspection.
    pub fn read_value(&mut self, capability: CapabilityId) -> Result<Value, CapabilityError> {
        self.prepared = None;
        self.reads.retain(|(id, _)| *id != capability);
        let manifest = self.manifest.view();
        manifest.required_grant(capability, Operation::Read)?;
        let spec = manifest.descriptor(capability)?.value;
        self.check_target()?;
        self.transport.begin_read(capability);
        let access = self.read_access(capability);
        let (value, context): (LuaValue, LuaValue) =
            self.runtime
                .call_with_hid(&mut self.transport, access, &self.runtime.read, |hid| {
                    (hid, capability.as_str())
                })?;
        let value = if capability == CapabilityId::PowerBattery {
            runtime::read_battery(value).map(Value::from)
        } else {
            read_value(spec, value)
        }
        .map_err(|_| CapabilityError::InvalidResponse)?;
        let context = Context::read(context).map_err(|_| CapabilityError::InvalidResponse)?;
        self.validate_readback(capability, &value, context)?;
        if capability == FIRMWARE {
            self.firmware = Some(
                FirmwareVersion::try_from(&value).map_err(|_| CapabilityError::InvalidResponse)?,
            );
        }
        self.reads.push((capability, context));
        Ok(value)
    }

    fn read_access(&self, capability: CapabilityId) -> HidCall<'static> {
        HidCall {
            capability,
            report: self.manifest.hid,
            binding: self.binding,
            frames: None,
            error: CapabilityError::InvalidResponse,
        }
    }

    fn validate_readback(
        &self,
        capability: CapabilityId,
        value: &Value,
        context: Option<Context>,
    ) -> Result<(), CapabilityError> {
        self.check_target()?;
        self.manifest
            .view()
            .descriptor(capability)?
            .value
            .validate(value)
            .map_err(|_| CapabilityError::InvalidResponse)?;
        self.transport
            .check_read_value(capability, value, context.map(Context::value))?;
        self.check_target()
    }

    fn check_target(&self) -> Result<(), CapabilityError> {
        self.runtime.check_deadline()?;
        if self.transport.binding() != self.binding {
            return Err(CapabilityError::TargetInvalid);
        }
        Ok(())
    }

    fn encode_setting(&self, setting: &Setting) -> Result<Vec<Vec<u8>>, CapabilityError> {
        let capability = setting.capability();
        let value = setting.to_value();
        self.manifest.view().validate_patch(&CanonicalPatch {
            capability,
            selector: None,
            value: value.clone(),
        })?;
        self.check_target()?;
        let context = self
            .context(capability)
            .ok_or(CapabilityError::UnsafeWrite)?;
        let argument = (|| {
            let value = runtime::to_luau(&self.runtime.lua, &value)?;
            let context = match context {
                None => LuaValue::Nil,
                Some(context) => context.to_luau(&self.runtime.lua)?,
            };
            self.runtime
                .call(&self.runtime.encode, (capability.as_str(), value, context))
        })();
        let frames = runtime::read_frames(
            self.runtime
                .result(argument, CapabilityError::UnsafeWrite)?,
            self.manifest.hid,
        )?;
        self.check_target()?;
        self.transport
            .check_write(setting, context.map(Context::value), &frames)?;
        self.check_target()?;
        Ok(frames)
    }

    fn context(&self, capability: CapabilityId) -> Option<Option<Context>> {
        self.reads
            .iter()
            .find(|(id, _)| *id == capability)
            .map(|(_, context)| *context)
    }
}

impl LuauControl<MockHidTransport> {
    /// Evaluate supplied plugin bytes using an offline-only mock session.
    pub fn new_offline(
        package: &Package,
        transport: MockHidTransport,
        deadline: Instant,
        diagnostics: DiagnosticCollector,
    ) -> Result<Self, CapabilityError> {
        let transport = transport.with_diagnostics(diagnostics.clone());
        Self::initialize(package, transport, deadline, Some(diagnostics))
    }
}

impl<T: HidTransport> DeviceControl for LuauControl<T> {
    fn binding(&self) -> [u64; 8] {
        self.binding
    }

    fn read_battery(&mut self) -> Result<rigpanel_plugin_api::BatteryReading, CapabilityError> {
        let value = self.read_value(CapabilityId::PowerBattery)?;
        rigpanel_plugin_api::BatteryReading::try_from(&value)
            .map_err(|_| CapabilityError::InvalidResponse)
    }

    fn read(&mut self, capability: CapabilityId) -> Result<Setting, CapabilityError> {
        if !capability.is_device_setting() {
            return Err(CapabilityError::UnsupportedCapability);
        }
        let value = self.read_value(capability)?;
        Setting::from_value(capability, &value).map_err(|_| CapabilityError::InvalidResponse)
    }

    fn read_context(&self, capability: CapabilityId) -> Option<u64> {
        self.context(capability).flatten().map(Context::value)
    }

    fn check_write_support(&mut self) -> Result<(), CapabilityError> {
        self.check_target()?;
        if self.write_supported {
            return Ok(());
        }
        if let Some(check) = &self.runtime.write_support {
            self.manifest
                .view()
                .required_grant(FIRMWARE, Operation::Read)?;
            self.transport.begin_read(FIRMWARE);
            let access = self.read_access(FIRMWARE);
            let version: LuaValue =
                self.runtime
                    .call_with_hid(&mut self.transport, access, check, |hid| hid)?;
            if !matches!(version, LuaValue::Nil) {
                let version = runtime::read_text(version)
                    .and_then(|text| FirmwareVersion::parse(&text))
                    .map_err(|_| CapabilityError::InvalidResponse)?;
                self.transport
                    .check_read_value(FIRMWARE, &version.clone().into(), None)?;
                self.firmware = Some(version);
            }
        }
        self.check_target()?;
        let support = self.transport.check_write_support();
        self.check_target()?;
        support?;
        self.write_supported = true;
        Ok(())
    }

    fn observed_firmware(&self) -> Option<&FirmwareVersion> {
        self.firmware.as_ref()
    }

    fn check_write_encoding(&self, setting: &Setting) -> Result<(), CapabilityError> {
        self.encode_setting(setting).map(drop)
    }

    fn prepare_write(&mut self, setting: &Setting) -> Result<(), CapabilityError> {
        self.prepared = None;
        let frames = self.encode_setting(setting)?;
        self.check_write_support()?;
        self.prepared = Some(PreparedWrite {
            setting: setting.clone(),
            frames,
        });
        Ok(())
    }

    fn write(&mut self, setting: &Setting) -> Result<(), CapabilityError> {
        let prepared = self.prepared.take().ok_or(CapabilityError::UnsafeWrite)?;
        self.check_target()?;
        if setting != &prepared.setting {
            return Err(CapabilityError::UnsafeWrite);
        }
        let capability = setting.capability();
        let context = self.read_context(capability);
        self.transport
            .check_write(setting, context, &prepared.frames)?;
        // A submitted or uncertain write must be followed by a fresh read
        // before this adapter can encode another write for this capability.
        self.reads.retain(|(id, _)| *id != capability);
        if let Some(write) = &self.runtime.write {
            let argument = (|| {
                Ok((
                    runtime::to_luau(&self.runtime.lua, &setting.to_value())?,
                    runtime::write_frames(&self.runtime.lua, &prepared.frames)?,
                ))
            })();
            let (value, frames) = self
                .runtime
                .result(argument, CapabilityError::UnsafeWrite)?;
            self.transport.begin_read(capability);
            self.runtime.call_with_hid::<_, _, ()>(
                &mut self.transport,
                HidCall {
                    capability,
                    report: self.manifest.hid,
                    binding: self.binding,
                    frames: Some(&prepared.frames),
                    error: CapabilityError::UnsafeWrite,
                },
                write,
                |hid| (hid, capability.as_str(), value, frames),
            )?;
        } else {
            for frame in prepared.frames {
                self.check_target()?;
                let sent = self.transport.send(&frame);
                self.check_target()?;
                sent.map_err(hid_error)?;
            }
        }
        Ok(())
    }
}

fn read_value(spec: ValueSpecView<'_>, value: LuaValue) -> Result<Value, CapabilityError> {
    match (spec, value) {
        (ValueSpecView::Bool, LuaValue::Boolean(value)) => Ok(Value::Bool(value)),
        (ValueSpecView::Integer { .. }, value) => runtime::integer(value).map(Value::Integer),
        (ValueSpecView::Choice(_), value) => runtime::read_text(value).map(Value::Choice),
        (ValueSpecView::FirmwareVersion, value) => {
            runtime::read_text(value).map(Value::FirmwareVersion)
        }
        (ValueSpecView::Peq, value) => runtime::read_curve(value).map(Value::Peq),
        _ => Err(CapabilityError::InvalidResponse),
    }
}
