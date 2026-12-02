use crate::ScopedDirectHidTransport;
use crate::diagnostics::DiagnosticCollector;
use crate::loader::Package;
use crate::runtime::{self, Context, HidCall, Runtime};
use crate::transport::{HidPhase, HidTransport, MockHidTransport, PlannedReport};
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
    write_support: Option<Result<(), CapabilityError>>,
    reads: Vec<ReadSample>,
    prepared: Option<PreparedWrite>,
}

struct PreparedWrite {
    setting: Setting,
    frames: Vec<PlannedReport>,
}

struct ReadSample {
    capability: CapabilityId,
    value: Value,
    context: Option<Context>,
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
                transport.is_direct(),
            )?,
            binding: transport.binding(),
            transport,
            firmware: None,
            write_support: None,
            reads: Vec::new(),
            prepared: None,
        })
    }

    pub fn into_transport(self) -> T {
        self.transport
    }

    pub fn output_may_have_submitted(&self) -> bool {
        self.transport.output_may_have_submitted()
    }

    pub fn setting_may_have_submitted(&self) -> bool {
        self.transport.setting_may_have_submitted()
    }

    pub fn verify_direct_target(&self) -> Result<(), CapabilityError> {
        self.check_target()?;
        self.transport.verify_direct_target()
    }

    pub fn inspect(&mut self) -> Result<Inspection, CapabilityError> {
        self.manifest
            .view()
            .required_grant(FIRMWARE, Operation::Read)?;
        let value = if let Some(inspect) = &self.runtime.inspect {
            self.prepared = None;
            self.check_target()?;
            let access = self.read_access(FIRMWARE, HidPhase::Inspect);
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
            self.read_value_in(FIRMWARE, HidPhase::Inspect)?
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
        self.read_value_in(capability, HidPhase::Read)
    }

    fn read_value_in(
        &mut self,
        capability: CapabilityId,
        phase: HidPhase,
    ) -> Result<Value, CapabilityError> {
        let result = self.read_value_in_phase(capability, phase);
        if let Err(error) = result {
            self.transport.halt_hid(error);
        }
        result
    }

    fn read_value_in_phase(
        &mut self,
        capability: CapabilityId,
        phase: HidPhase,
    ) -> Result<Value, CapabilityError> {
        self.prepared = None;
        self.reads.retain(|sample| sample.capability != capability);
        let manifest = self.manifest.view();
        manifest.required_grant(capability, Operation::Read)?;
        let spec = manifest.descriptor(capability)?.value;
        self.check_target()?;
        let access = self.read_access(capability, phase);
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
        self.reads.push(ReadSample {
            capability,
            value: value.clone(),
            context,
        });
        Ok(value)
    }

    fn read_access(&self, capability: CapabilityId, phase: HidPhase) -> HidCall<'static> {
        HidCall {
            capability,
            phase,
            report: self.manifest.hid,
            binding: self.binding,
            frames: None,
            preflight: None,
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

    fn encode_setting(&self, setting: &Setting) -> Result<Vec<PlannedReport>, CapabilityError> {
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
        let direct = self.transport.is_direct();
        let output = self
            .runtime
            .result(argument, CapabilityError::UnsafeWrite)
            .map_err(|error| {
                if direct && error == CapabilityError::UnsupportedFirmware {
                    CapabilityError::UnsafeWrite
                } else {
                    error
                }
            })?;
        let frames = runtime::read_frames(output, self.manifest.hid, direct)?;
        self.check_target()?;
        self.transport.check_write(
            setting,
            context.map(Context::value),
            &frames
                .iter()
                .map(|frame| frame.bytes.clone())
                .collect::<Vec<_>>(),
        )?;
        self.check_target()?;
        Ok(frames)
    }

    fn context(&self, capability: CapabilityId) -> Option<Option<Context>> {
        self.sample(capability).map(|sample| sample.context)
    }

    fn sample(&self, capability: CapabilityId) -> Option<&ReadSample> {
        self.reads
            .iter()
            .find(|sample| sample.capability == capability)
    }

    /// Validate the current snapshot and freeze the one authorized plan.
    /// The original value must be recoverable in the same comparison context.
    pub fn prepare_direct_write(
        &mut self,
        before: &Setting,
        desired: &Setting,
    ) -> Result<(), CapabilityError> {
        self.prepared = None;
        if !self.transport.is_direct() {
            return Err(CapabilityError::UnsupportedOperation);
        }
        if before.capability() != desired.capability()
            || self
                .sample(desired.capability())
                .is_none_or(|sample| sample.value != before.to_value())
        {
            return Err(CapabilityError::UnsafeWrite);
        }
        self.check_write_encoding(before)?;
        let frames = self.encode_setting(desired)?;
        self.check_write_support_for(desired.capability())?;
        self.transport.freeze_write_plan(&frames)?;
        self.prepared = Some(PreparedWrite {
            setting: desired.clone(),
            frames,
        });
        Ok(())
    }

    /// For direct workers, scope the compatibility callback's retry allowance
    /// to the setting operation rather than to standalone firmware inspection.
    pub fn check_write_support_for(
        &mut self,
        capability: CapabilityId,
    ) -> Result<(), CapabilityError> {
        self.check_target()?;
        if let Some(result) = self.write_support {
            return result;
        }
        let result = self.check_compatibility(capability);
        if result.is_ok()
            || (self.transport.is_direct() && result == Err(CapabilityError::UnsupportedFirmware))
        {
            self.write_support = Some(result);
        } else {
            if let Err(error) = result {
                self.transport.halt_hid(error);
            }
        }
        result
    }

    fn check_compatibility(&mut self, capability: CapabilityId) -> Result<(), CapabilityError> {
        if let Some(check) = &self.runtime.write_support {
            self.manifest
                .view()
                .required_grant(FIRMWARE, Operation::Read)?;
            let read_key = if self.transport.is_direct() {
                capability
            } else {
                FIRMWARE
            };
            let access = self.read_access(read_key, HidPhase::Compatibility);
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
            } else if self.transport.is_direct() {
                return Err(CapabilityError::UnsupportedFirmware);
            }
        }
        self.check_target()?;
        let support = self.transport.check_write_support();
        self.check_target()?;
        support
    }

    /// Recheck the package and authorization immediately before the first
    /// planned setting report. The scoped transport also reproves uniqueness.
    pub fn write_with_preflight(
        &mut self,
        setting: &Setting,
        recheck: &dyn Fn() -> Result<(), CapabilityError>,
    ) -> Result<(), CapabilityError> {
        self.execute_write(setting, Some(recheck))
    }

    fn execute_write(
        &mut self,
        setting: &Setting,
        preflight: Option<&dyn Fn() -> Result<(), CapabilityError>>,
    ) -> Result<(), CapabilityError> {
        let result = self.execute_plan(setting, preflight);
        if let Err(error) = result {
            self.transport.halt_hid(error);
        }
        result
    }

    fn execute_plan(
        &mut self,
        setting: &Setting,
        preflight: Option<&dyn Fn() -> Result<(), CapabilityError>>,
    ) -> Result<(), CapabilityError> {
        let prepared = self.prepared.take().ok_or(CapabilityError::UnsafeWrite)?;
        self.check_target()?;
        if setting != &prepared.setting {
            return Err(CapabilityError::UnsafeWrite);
        }
        let capability = setting.capability();
        let context = self.read_context(capability);
        self.transport.check_write(
            setting,
            context,
            &prepared
                .frames
                .iter()
                .map(|frame| frame.bytes.clone())
                .collect::<Vec<_>>(),
        )?;
        // A submitted or uncertain write must be followed by a fresh read
        // before this adapter can encode another write for this capability.
        self.reads.retain(|sample| sample.capability != capability);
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
            self.runtime.call_with_hid::<_, _, ()>(
                &mut self.transport,
                HidCall {
                    capability,
                    phase: HidPhase::Write,
                    report: self.manifest.hid,
                    binding: self.binding,
                    frames: Some(&prepared.frames),
                    preflight,
                    error: CapabilityError::UnsafeWrite,
                },
                write,
                |hid| (hid, capability.as_str(), value, frames),
            )?;
        } else {
            if self.transport.is_direct() {
                self.transport
                    .begin_hid_phase(capability, HidPhase::Write)?;
            }
            if let Some(preflight) = preflight {
                preflight()?;
            }
            for frame in prepared.frames {
                self.check_target()?;
                self.transport.send_planned(&frame)?;
                self.check_target()?;
            }
            self.transport.complete_hid_phase()?;
        }
        Ok(())
    }
}

impl LuauControl<ScopedDirectHidTransport<MockHidTransport>> {
    pub fn new_direct_offline(
        package: &Package,
        mock: MockHidTransport,
        deadline: Instant,
        diagnostics: DiagnosticCollector,
    ) -> Result<Self, CapabilityError> {
        let mock = mock.with_diagnostics(diagnostics.clone());
        let transport = ScopedDirectHidTransport::offline(mock, package.manifest().hid, deadline);
        Self::initialize(package, transport, deadline, Some(diagnostics))
    }

    /// Exercise the live diagnostic boundary with an offline fake HID session.
    pub fn new_direct_simulated(
        package: &Package,
        mock: MockHidTransport,
        deadline: Instant,
    ) -> Result<Self, CapabilityError> {
        let transport = ScopedDirectHidTransport::offline(mock, package.manifest().hid, deadline);
        Self::initialize(package, transport, deadline, None)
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

    fn read_after_write(&mut self, capability: CapabilityId) -> Result<Setting, CapabilityError> {
        if !capability.is_device_setting() {
            return Err(CapabilityError::UnsupportedCapability);
        }
        let value = self.read_value_in(capability, HidPhase::Readback)?;
        Setting::from_value(capability, &value).map_err(|_| CapabilityError::InvalidResponse)
    }

    fn read_context(&self, capability: CapabilityId) -> Option<u64> {
        self.context(capability).flatten().map(Context::value)
    }

    fn check_write_support(&mut self) -> Result<(), CapabilityError> {
        self.check_write_support_for(FIRMWARE)
    }

    fn observed_firmware(&self) -> Option<&FirmwareVersion> {
        self.firmware.as_ref()
    }

    fn check_write_encoding(&self, setting: &Setting) -> Result<(), CapabilityError> {
        self.encode_setting(setting).map(drop)
    }

    fn prepare_write(&mut self, setting: &Setting) -> Result<(), CapabilityError> {
        self.prepared = None;
        if self.transport.is_direct() {
            return Err(CapabilityError::UnsafeWrite);
        }
        let frames = self.encode_setting(setting)?;
        self.check_write_support()?;
        self.prepared = Some(PreparedWrite {
            setting: setting.clone(),
            frames,
        });
        Ok(())
    }

    fn write(&mut self, setting: &Setting) -> Result<(), CapabilityError> {
        self.execute_write(setting, None)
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
