use crate::ScopedDirectHidTransport;
use crate::diagnostics::DiagnosticCollector;
use crate::runtime::{self, Context, HidCall, Runtime};
use crate::transport::{HidPhase, HidTransport, MockHidTransport, PlannedReport};
use mlua::Value as LuaValue;
use rigpanel_plugin_api::{
    CanonicalPatch, CapabilityError, CapabilityId, DeviceControl, ExternalManifest,
    FirmwareVersion, GrantClass, Inspection, Observation, ObservedState, Operation, ReadbackRule,
    Setting, SettingKey, SettingValue, Unit, Value, ValueSpecView, readback_matches,
};
use rigpanel_plugin_package::loader::Package;
use std::time::Instant;

const FIRMWARE: CapabilityId = CapabilityId::DeviceFirmwareVersion;
const FIRMWARE_KEY: SettingKey = SettingKey::Standard(FIRMWARE);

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
    setting: SettingValue,
    frames: Vec<PlannedReport>,
}

struct ReadSample {
    key: SettingKey,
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

    /// Initialize a fresh sandboxed VM from cached precompiled bytecode for
    /// this transaction. Guarantees complete reset of mutable Luau globals
    /// and module upvalues across persistent-worker transactions.
    pub fn new_with_bytecode(
        package: &Package,
        bytecode: &[u8],
        transport: T,
        deadline: Instant,
    ) -> Result<Self, CapabilityError> {
        let manifest = package.manifest();
        manifest.validate()?;
        let v4_collections = if manifest.schema_version >= 4 {
            manifest.hid_collections.clone()
        } else {
            Vec::new()
        };
        Ok(Self {
            manifest: manifest.clone(),
            runtime: Runtime::new_with_collections(
                None,
                Some(bytecode),
                package.source_layout(),
                deadline,
                None,
                transport.is_direct(),
                manifest.requires_encode(),
                true,
                v4_collections,
            )?,
            binding: transport.binding(),
            transport,
            firmware: None,
            write_support: None,
            reads: Vec::new(),
            prepared: None,
        })
    }

    pub(crate) fn initialize(
        package: &Package,
        transport: T,
        deadline: Instant,
        diagnostics: Option<DiagnosticCollector>,
    ) -> Result<Self, CapabilityError> {
        let manifest = package.manifest();
        manifest.validate()?;
        let v4_collections = if manifest.schema_version >= 4 {
            manifest.hid_collections.clone()
        } else {
            Vec::new()
        };
        Ok(Self {
            manifest: manifest.clone(),
            runtime: Runtime::new_with_collections(
                Some(package.source()),
                None,
                package.source_layout(),
                deadline,
                diagnostics,
                transport.is_direct(),
                manifest.requires_encode(),
                true,
                v4_collections,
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

    pub fn readback_rule_for_key(&self, key: &SettingKey) -> ReadbackRule {
        self.manifest.readback_rule(key)
    }

    fn budget_for_key(&self, key: &SettingKey) -> crate::direct::WriteBudget {
        if self.manifest.schema_version >= 4
            && key.capability() == Some(CapabilityId::MacroOnboard)
            && self
                .manifest
                .required_grant(CapabilityId::MacroOnboard, Operation::Write)
                == Ok(GrantClass::Onboard)
        {
            crate::direct::WriteBudget::V4_ONBOARD_MACRO
        } else {
            crate::direct::WriteBudget::STANDARD
        }
    }

    /// Preserve a per-item rejection only when this direct read attempted no I/O.
    pub fn read_batch_setting(
        &mut self,
        key: &SettingKey,
    ) -> Result<Result<SettingValue, CapabilityError>, CapabilityError> {
        match self.read_setting_in(key, HidPhase::BatchRead) {
            Ok(value) => Ok(Ok(value)),
            Err(error)
                if self
                    .transport
                    .discard_pre_io_rejection(HidPhase::BatchRead, error) =>
            {
                Ok(Err(error))
            }
            Err(error) => Err(error),
        }
    }

    pub fn inspect(&mut self) -> Result<Inspection, CapabilityError> {
        self.manifest.required_grant(FIRMWARE, Operation::Read)?;
        let value = if let Some(inspect) = &self.runtime.inspect {
            self.prepared = None;
            self.check_target()?;
            let access = self.read_access(&FIRMWARE_KEY, HidPhase::Inspect);
            let value: LuaValue =
                self.runtime
                    .call_with_hid(&mut self.transport, access, inspect, |hid| hid)?;
            let value = Value::FirmwareVersion(
                runtime::read_text(value).map_err(|_| CapabilityError::InvalidResponse)?,
            );
            self.validate_readback(&FIRMWARE_KEY, &value, None)?;
            self.firmware = Some(
                FirmwareVersion::try_from(&value).map_err(|_| CapabilityError::InvalidResponse)?,
            );
            value
        } else {
            self.read_key_value_in(&FIRMWARE_KEY, HidPhase::Inspect)?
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
        self.read_key_value(&SettingKey::Standard(capability))
    }

    /// Read a declared key, including read-only standard observations.
    pub fn read_key_value(&mut self, key: &SettingKey) -> Result<Value, CapabilityError> {
        self.read_key_value_in(key, HidPhase::Read)
    }

    pub fn read_setting(&mut self, key: &SettingKey) -> Result<SettingValue, CapabilityError> {
        self.read_setting_in(key, HidPhase::Read)
    }

    pub fn read_setting_after_write(
        &mut self,
        key: &SettingKey,
    ) -> Result<SettingValue, CapabilityError> {
        self.read_setting_in(key, HidPhase::Readback)
    }

    fn read_setting_in(
        &mut self,
        key: &SettingKey,
        phase: HidPhase,
    ) -> Result<SettingValue, CapabilityError> {
        if let Some(capability) = key.capability()
            && !capability.is_device_setting()
        {
            return Err(CapabilityError::UnsupportedCapability);
        }
        let value = self.read_key_value_in(key, phase)?;
        SettingValue::from_key_and_value(key, &value).map_err(|_| CapabilityError::InvalidResponse)
    }

    fn read_key_value_in(
        &mut self,
        key: &SettingKey,
        phase: HidPhase,
    ) -> Result<Value, CapabilityError> {
        let result = self.read_value_in_phase(key, phase);
        if let Err(error) = result
            && !(self.transport.is_direct()
                && matches!(phase, HidPhase::Read | HidPhase::BatchRead)
                && error == CapabilityError::UnsupportedFirmware)
        {
            self.transport.halt_hid(error);
        }
        result
    }

    fn read_value_in_phase(
        &mut self,
        key: &SettingKey,
        phase: HidPhase,
    ) -> Result<Value, CapabilityError> {
        self.prepared = None;
        self.reads.retain(|sample| &sample.key != key);
        let spec = Self::read_spec(&self.manifest, self.transport.is_direct(), key)?;
        self.check_target()?;
        self.transport.configure_budget(self.budget_for_key(key));
        let access = self.read_access(key, phase);
        let name = key.luau_name();
        let selector_arg = runtime::selector_to_luau(&self.runtime.lua, key.selector())
            .map_err(|_| CapabilityError::InvalidResponse)?;
        let (value, context): (LuaValue, LuaValue) =
            self.runtime
                .call_with_hid(&mut self.transport, access, &self.runtime.read, |hid| {
                    (hid, name.as_ref().to_owned(), selector_arg)
                })?;
        let value = if *key == SettingKey::Standard(CapabilityId::PowerBattery) {
            runtime::read_battery(value).map(Value::from)
        } else {
            read_value(spec, value)
        }
        .map_err(|_| CapabilityError::InvalidResponse)?;
        let context = Context::read(context).map_err(|_| CapabilityError::InvalidResponse)?;
        self.validate_readback(key, &value, context)?;
        if *key == FIRMWARE_KEY {
            self.firmware = Some(
                FirmwareVersion::try_from(&value).map_err(|_| CapabilityError::InvalidResponse)?,
            );
        }
        self.reads.push(ReadSample {
            key: key.clone(),
            value: value.clone(),
            context,
        });
        Ok(value)
    }

    fn read_spec<'a>(
        manifest: &'a ExternalManifest,
        direct: bool,
        key: &SettingKey,
    ) -> Result<ValueSpecView<'a>, CapabilityError> {
        match key {
            SettingKey::Standard(capability) => {
                manifest.required_grant(*capability, Operation::Read)?;
                manifest.validate_selector(*capability, None, false)?;
                Ok(manifest.descriptor(*capability)?.value)
            }
            SettingKey::Indexed {
                capability,
                selector,
            } => {
                manifest.required_grant(*capability, Operation::Read)?;
                manifest.validate_selector(*capability, Some(selector), false)?;
                Ok(manifest.descriptor(*capability)?.value)
            }
            SettingKey::Custom(key) => {
                if !direct {
                    return Err(CapabilityError::PermissionDenied);
                }
                Ok(manifest.custom_setting(key)?.value_spec())
            }
        }
    }

    fn read_access<'a>(&self, key: &'a SettingKey, phase: HidPhase) -> HidCall<'a> {
        HidCall {
            key,
            phase,
            report: self.manifest.hid,
            binding: self.binding,
            frames: None,
            preflight: None,
            error: CapabilityError::InvalidResponse,
            read_only: false,
        }
    }

    fn validate_readback(
        &self,
        key: &SettingKey,
        value: &Value,
        context: Option<Context>,
    ) -> Result<(), CapabilityError> {
        self.check_target()?;
        Self::read_spec(&self.manifest, self.transport.is_direct(), key)?
            .validate_reading(value)
            .map_err(|_| CapabilityError::InvalidResponse)?;
        if key.capability() == Some(CapabilityId::MacroOnboard)
            && let Value::OnboardMacro(macro_ir) = value
        {
            let macro_spec = self
                .manifest
                .onboard_macro
                .as_ref()
                .ok_or(CapabilityError::InvalidResponse)?;
            macro_ir
                .validate_against(macro_spec)
                .map_err(|_| CapabilityError::InvalidResponse)?;
        }
        self.transport
            .check_key_read_value(key, value, context.map(Context::value))?;
        self.check_target()
    }

    fn check_target(&self) -> Result<(), CapabilityError> {
        self.runtime.check_deadline()?;
        if self.transport.binding() != self.binding {
            return Err(CapabilityError::TargetInvalid);
        }
        Ok(())
    }

    fn encode_setting(
        &self,
        setting: &SettingValue,
    ) -> Result<Vec<PlannedReport>, CapabilityError> {
        let key = setting.key();
        let value = setting.to_value();
        match setting {
            SettingValue::Standard(setting) => {
                self.manifest.validate_patch(&CanonicalPatch {
                    capability: setting.capability(),
                    selector: None,
                    value: value.clone(),
                })?;
            }
            SettingValue::Indexed { selector, setting } => {
                self.manifest.validate_patch(&CanonicalPatch {
                    capability: setting.capability(),
                    selector: Some(selector.clone()),
                    value: value.clone(),
                })?;
            }
            SettingValue::Custom { key, value } => {
                if !self.transport.is_direct() {
                    return Err(CapabilityError::PermissionDenied);
                }
                let setting = self.manifest.custom_setting(key)?;
                setting
                    .write_grant()
                    .ok_or(CapabilityError::UnsupportedOperation)?;
                setting.validate_value(value)?;
            }
        }
        self.check_target()?;
        let context = self.context(&key).ok_or(CapabilityError::UnsafeWrite)?;
        let encode = self
            .runtime
            .encode
            .as_ref()
            .ok_or(CapabilityError::UnsafeWrite)?;
        let name = key.luau_name();
        let argument = (|| {
            let value = runtime::to_luau(&self.runtime.lua, &value)?;
            let context = match context {
                None => LuaValue::Nil,
                Some(context) => context.to_luau(&self.runtime.lua)?,
            };
            let selector = runtime::selector_to_luau(&self.runtime.lua, key.selector())?;
            self.runtime
                .call(encode, (name.as_ref(), value, context, selector))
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
        let budget = self.budget_for_key(&key);
        let frames = runtime::read_frames(output, self.manifest.hid, direct, budget)?;
        self.check_target()?;
        self.transport.check_setting_write(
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

    pub fn setting_context(&self, key: &SettingKey) -> Option<u64> {
        self.context(key).flatten().map(Context::value)
    }

    pub fn check_setting_encoding(&self, setting: &SettingValue) -> Result<(), CapabilityError> {
        self.encode_setting(setting).map(drop)
    }

    fn context(&self, key: &SettingKey) -> Option<Option<Context>> {
        self.sample(key).map(|sample| sample.context)
    }

    fn sample(&self, key: &SettingKey) -> Option<&ReadSample> {
        self.reads.iter().find(|sample| &sample.key == key)
    }

    /// Validate the current snapshot and freeze the one authorized plan.
    /// The original value must be recoverable in the same comparison context.
    pub fn prepare_direct_write(
        &mut self,
        before: &Setting,
        desired: &Setting,
    ) -> Result<(), CapabilityError> {
        self.prepare_direct_setting_write(
            &SettingValue::Standard(before.clone()),
            &SettingValue::Standard(desired.clone()),
        )
    }

    pub fn prepare_direct_setting_write(
        &mut self,
        before: &SettingValue,
        desired: &SettingValue,
    ) -> Result<(), CapabilityError> {
        self.prepared = None;
        if !self.transport.is_direct() {
            return Err(CapabilityError::UnsupportedOperation);
        }
        let key = desired.key();
        let rule = self.manifest.readback_rule(&key);
        let observed = self
            .sample(&key)
            .ok_or(CapabilityError::UnsafeWrite)
            .and_then(|sample| {
                SettingValue::from_key_and_value(&key, &sample.value)
                    .map_err(|_| CapabilityError::UnsafeWrite)
            })?;
        if before.key() != key || !readback_matches(rule, before, &observed) {
            return Err(CapabilityError::UnsafeWrite);
        }
        self.check_setting_encoding(before)?;
        let frames = self.encode_setting(desired)?;
        self.check_setting_write_support(&key)?;
        self.transport.configure_budget(self.budget_for_key(&key));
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
        self.check_setting_write_support(&SettingKey::Standard(capability))
    }

    pub fn check_setting_write_support(&mut self, key: &SettingKey) -> Result<(), CapabilityError> {
        if let SettingKey::Custom(key) = key {
            if !self.transport.is_direct() {
                return Err(CapabilityError::PermissionDenied);
            }
            self.manifest
                .custom_setting(key)?
                .write_grant()
                .ok_or(CapabilityError::UnsupportedOperation)?;
        }
        self.check_target()?;
        if let Some(result) = self.write_support {
            return result;
        }
        let result = self.check_compatibility(key);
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

    /// A compatibility refusal before I/O can leave a v3 batch with read-only values.
    pub fn check_batch_setting_write_support(
        &mut self,
        key: &SettingKey,
    ) -> Result<bool, CapabilityError> {
        match self.check_setting_write_support(key) {
            Ok(()) => Ok(true),
            Err(CapabilityError::UnsupportedFirmware) => Ok(false),
            Err(error)
                if self.manifest.schema_version >= 3
                    && self
                        .transport
                        .discard_pre_io_rejection(HidPhase::Compatibility, error) =>
            {
                // Cache missing compatibility evidence, as for an unsupported version.
                self.write_support = Some(Err(CapabilityError::UnsupportedFirmware));
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    fn check_compatibility(&mut self, key: &SettingKey) -> Result<(), CapabilityError> {
        if let Some(check) = &self.runtime.write_support {
            self.manifest.required_grant(FIRMWARE, Operation::Read)?;
            let read_key = if self.transport.is_direct() {
                key
            } else {
                &FIRMWARE_KEY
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
        self.write_setting_with_preflight(&SettingValue::Standard(setting.clone()), recheck)
    }

    pub fn write_setting_with_preflight(
        &mut self,
        setting: &SettingValue,
        recheck: &dyn Fn() -> Result<(), CapabilityError>,
    ) -> Result<(), CapabilityError> {
        self.execute_write(setting, Some(recheck))
    }

    fn execute_write(
        &mut self,
        setting: &SettingValue,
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
        setting: &SettingValue,
        preflight: Option<&dyn Fn() -> Result<(), CapabilityError>>,
    ) -> Result<(), CapabilityError> {
        let prepared = self.prepared.take().ok_or(CapabilityError::UnsafeWrite)?;
        self.check_target()?;
        if setting != &prepared.setting {
            return Err(CapabilityError::UnsafeWrite);
        }
        let key = setting.key();
        let context = self.setting_context(&key);
        self.transport.check_setting_write(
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
        self.reads.retain(|sample| sample.key != key);
        if let Some(write) = &self.runtime.write {
            let name = key.luau_name();
            let argument = (|| {
                Ok((
                    runtime::to_luau(&self.runtime.lua, &setting.to_value())?,
                    runtime::write_frames(&self.runtime.lua, &prepared.frames)?,
                    runtime::selector_to_luau(&self.runtime.lua, key.selector())?,
                ))
            })();
            let (value, frames, selector) = self
                .runtime
                .result(argument, CapabilityError::UnsafeWrite)?;
            self.runtime.call_with_hid::<_, _, ()>(
                &mut self.transport,
                HidCall {
                    key: &key,
                    phase: HidPhase::Write,
                    report: self.manifest.hid,
                    binding: self.binding,
                    frames: Some(&prepared.frames),
                    preflight,
                    error: CapabilityError::UnsafeWrite,
                    read_only: false,
                },
                write,
                |hid| (hid, name.as_ref(), value, frames, selector),
            )?;
        } else {
            if self.transport.is_direct() {
                self.transport.begin_hid_phase(&key, HidPhase::Write)?;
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

    pub fn new_direct_simulated_with_bytecode(
        package: &Package,
        bytecode: &[u8],
        mock: MockHidTransport,
        deadline: Instant,
    ) -> Result<Self, CapabilityError> {
        let transport = ScopedDirectHidTransport::offline(mock, package.manifest().hid, deadline);
        Self::new_with_bytecode(package, bytecode, transport, deadline)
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
        match self.read_setting(&SettingKey::Standard(capability))? {
            SettingValue::Standard(setting) => Ok(setting),
            SettingValue::Indexed { .. } | SettingValue::Custom { .. } => {
                Err(CapabilityError::InvalidResponse)
            }
        }
    }

    fn read_after_write(&mut self, capability: CapabilityId) -> Result<Setting, CapabilityError> {
        match self.read_setting_after_write(&SettingKey::Standard(capability))? {
            SettingValue::Standard(setting) => Ok(setting),
            SettingValue::Indexed { .. } | SettingValue::Custom { .. } => {
                Err(CapabilityError::InvalidResponse)
            }
        }
    }

    fn read_context(&self, capability: CapabilityId) -> Option<u64> {
        self.setting_context(&SettingKey::Standard(capability))
    }

    fn check_write_support(&mut self) -> Result<(), CapabilityError> {
        self.check_write_support_for(FIRMWARE)
    }

    fn observed_firmware(&self) -> Option<&FirmwareVersion> {
        self.firmware.as_ref()
    }

    fn check_write_encoding(&self, setting: &Setting) -> Result<(), CapabilityError> {
        self.check_setting_encoding(&SettingValue::Standard(setting.clone()))
    }

    fn prepare_write(&mut self, setting: &Setting) -> Result<(), CapabilityError> {
        self.prepared = None;
        if self.transport.is_direct() {
            return Err(CapabilityError::UnsafeWrite);
        }
        let setting = SettingValue::Standard(setting.clone());
        let frames = self.encode_setting(&setting)?;
        self.check_write_support()?;
        self.prepared = Some(PreparedWrite { setting, frames });
        Ok(())
    }

    fn write(&mut self, setting: &Setting) -> Result<(), CapabilityError> {
        self.execute_write(&SettingValue::Standard(setting.clone()), None)
    }
}

fn read_value(spec: ValueSpecView<'_>, value: LuaValue) -> Result<Value, CapabilityError> {
    match (spec, value) {
        (ValueSpecView::Bool, LuaValue::Boolean(value)) => Ok(Value::Bool(value)),
        (
            ValueSpecView::Integer {
                unit: Unit::HalfDecibel,
                ..
            },
            value,
        ) => runtime::integer(value).map(Value::HalfDecibel),
        (ValueSpecView::Integer { .. }, value) => runtime::integer(value).map(Value::Integer),
        (ValueSpecView::Choice(_), value) => runtime::read_text(value).map(Value::Choice),
        (ValueSpecView::FirmwareVersion, value) => {
            runtime::read_text(value).map(Value::FirmwareVersion)
        }
        (ValueSpecView::Peq, value) => runtime::read_curve(value).map(Value::Peq),
        (ValueSpecView::Record(fields), value) => runtime::read_record(fields, value),
        (ValueSpecView::TriggerBinding, value) => {
            runtime::read_trigger_binding(value).map(Value::TriggerBinding)
        }
        (ValueSpecView::OnboardMacro, value) => {
            runtime::read_onboard_macro(value).map(Value::OnboardMacro)
        }
        _ => Err(CapabilityError::InvalidResponse),
    }
}
