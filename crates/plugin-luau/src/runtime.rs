use crate::DEVICE_BUDGET;
use crate::diagnostics::{
    DiagnosticCollector, ExchangeKind, FRAME_BYTES, Frame, LogLevel, MatchOutcome, TraceKind,
};
use crate::transport::{HidPhase, HidTransport, PlannedReport};
use crate::vm_diagnostics::{self, VmDiagnostics, VmReturn};
use mlua::{
    Buffer, ChunkMode, Error, Function, IntoLuaMulti, Lua, LuaOptions, StdLib, Table,
    Value as LuaValue, VmState,
};
use rigpanel_plugin_api::{CapabilityError, EqBand, EqCurve, HidCollectionSpec, SettingKey, Value};
use std::cell::{Cell, RefCell};
use std::io::Read as _;
use std::time::Instant;

const MEMORY_LIMIT: usize = 16 * 1024 * 1024;
const ACTIVE_HID: &str = "rigpanel.current_hid";
const MAX_OUTPUT_FRAMES: usize = 32;
const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;
const MAX_VALUE_TEXT_BYTES: usize = 128;

enum SourceChunk<'a> {
    Text(&'a str),
    Binary(&'a [u8]),
}

pub(crate) struct Runtime {
    pub(crate) inspect: Option<Function>,
    pub(crate) write_support: Option<Function>,
    pub(crate) read: Function,
    pub(crate) encode: Option<Function>,
    pub(crate) write: Option<Function>,
    pub(crate) lua: Lua,
    pub(crate) deadline: Instant,
    diagnostics: Option<DiagnosticCollector>,
    vm_diagnostics: Option<VmDiagnostics>,
}

impl Runtime {
    pub(crate) fn new(
        source: &str,
        layout: (&'static str, u32),
        deadline: Instant,
        diagnostics: Option<DiagnosticCollector>,
        direct: bool,
        requires_encode: bool,
    ) -> Result<Self, CapabilityError> {
        Self::new_inner(
            SourceChunk::Text(source),
            layout,
            deadline,
            diagnostics,
            direct,
            requires_encode,
        )
    }

    /// Construct a brand-new sandboxed VM from cached precompiled bytecode so
    /// every transaction starts with completely reset globals and upvalues.
    pub(crate) fn new_with_bytecode(
        bytecode: &[u8],
        layout: (&'static str, u32),
        deadline: Instant,
        diagnostics: Option<DiagnosticCollector>,
        direct: bool,
        requires_encode: bool,
    ) -> Result<Self, CapabilityError> {
        Self::new_inner(
            SourceChunk::Binary(bytecode),
            layout,
            deadline,
            diagnostics,
            direct,
            requires_encode,
        )
    }

    fn new_inner(
        chunk: SourceChunk<'_>,
        layout: (&'static str, u32),
        deadline: Instant,
        diagnostics: Option<DiagnosticCollector>,
        direct: bool,
        requires_encode: bool,
    ) -> Result<Self, CapabilityError> {
        let deadline = deadline.min(Instant::now() + DEVICE_BUDGET);
        within_budget(deadline)?;
        let result = Self::initialize(
            chunk,
            layout,
            deadline,
            diagnostics,
            direct,
            requires_encode,
        );
        within_budget(deadline)?;
        result.map_err(|error| map_error(&error, CapabilityError::InvalidDescriptor))
    }

    fn initialize(
        chunk: SourceChunk<'_>,
        layout: (&'static str, u32),
        deadline: Instant,
        diagnostics: Option<DiagnosticCollector>,
        direct: bool,
        requires_encode: bool,
    ) -> mlua::Result<Self> {
        let lua = Lua::new_with(
            StdLib::BIT
                | StdLib::BUFFER
                | StdLib::MATH
                | StdLib::STRING
                | StdLib::TABLE
                | StdLib::UTF8,
            LuaOptions::default(),
        )?;
        lua.set_memory_limit(MEMORY_LIMIT)?;
        lua.set_interrupt(move |_| {
            within_budget(deadline).map_err(Error::external)?;
            Ok(VmState::Continue)
        });
        let globals = lua.globals();
        keep_safe_globals(&globals)?;
        globals.raw_set(
            "rigpanel",
            rigpanel_table(&lua, diagnostics.as_ref(), direct)?,
        )?;
        let vm_diagnostics = diagnostics
            .as_ref()
            .map(|diagnostics| VmDiagnostics::new(&lua, diagnostics.clone(), layout, deadline))
            .transpose()?;
        lua.sandbox(true)?;
        lua.globals().set_readonly(true);
        within_budget(deadline).map_err(Error::external)?;

        let chunk_name = if diagnostics.is_some() {
            format!("={}", layout.0)
        } else {
            "=rigpanel plugin".into()
        };
        let loaded = match chunk {
            SourceChunk::Text(source) => lua
                .load(source)
                .set_name(chunk_name)
                .set_mode(ChunkMode::Text)
                .into_function(),
            SourceChunk::Binary(bytecode) => lua
                .load(bytecode)
                .set_name(chunk_name)
                .set_mode(crate::bytecode::BytecodeCache::chunk_mode())
                .into_function(),
        };
        let module = loaded.inspect_err(|error| {
            if let Some(vm) = &vm_diagnostics {
                vm.compile_error(error);
            }
        })?;
        within_budget(deadline).map_err(Error::external)?;
        let module = vm_diagnostics::call(&lua, vm_diagnostics.as_ref(), &module, ())?;
        let module = plain_table(module).map_err(Error::external)?;
        let inspect = export(&module, "inspect", false)?;
        let write_support = export(&module, "check_write_support", false)?;
        let read = export(&module, "read", true)?.expect("required export");
        let encode = export(&module, "encode", requires_encode)?;
        let write = export(&module, "write", false)?;
        Ok(Self {
            inspect,
            write_support,
            read,
            encode,
            write,
            lua,
            deadline,
            diagnostics,
            vm_diagnostics,
        })
    }

    pub(crate) fn check_deadline(&self) -> Result<(), CapabilityError> {
        within_budget(self.deadline)
    }

    pub(crate) fn result<R>(
        &self,
        result: mlua::Result<R>,
        fallback: CapabilityError,
    ) -> Result<R, CapabilityError> {
        let result = result.map_err(|error| map_error(&error, fallback));
        if result.as_ref().err() != Some(&CapabilityError::CleanupPending) {
            self.check_deadline()?;
        }
        result
    }

    pub(crate) fn call<R: VmReturn>(
        &self,
        function: &Function,
        args: impl IntoLuaMulti,
    ) -> mlua::Result<R> {
        vm_diagnostics::call(&self.lua, self.vm_diagnostics.as_ref(), function, args)
    }

    pub(crate) fn call_with_hid<T, A, R>(
        &self,
        transport: &mut T,
        policy: HidCall<'_>,
        function: &Function,
        args: impl FnOnce(Table) -> A,
    ) -> Result<R, CapabilityError>
    where
        T: HidTransport,
        A: IntoLuaMulti,
        R: VmReturn,
    {
        self.check_deadline()?;
        transport.begin_hid_phase(policy.key, policy.phase)?;
        let direct = transport.is_direct();
        let access = HidAccess {
            transport: RefCell::new(transport),
            policy,
            deadline: self.deadline,
            diagnostics: self.diagnostics.as_ref(),
            trace: self
                .diagnostics
                .as_ref()
                .filter(|kind| kind.trace_enabled()),
            next_frame: Cell::new(0),
            vm_diagnostics: self.vm_diagnostics.as_ref(),
        };
        let result = self.lua.scope(|scope| {
            let hid = self.lua.create_table_with_capacity(0, 4)?;
            hid.raw_set(
                "query",
                scope.create_function(|lua, args| access.query(lua, args, false))?,
            )?;
            if direct {
                hid.raw_set(
                    "try_query",
                    scope.create_function(|lua, args| access.query(lua, args, true))?,
                )?;
                // Read-only metadata; both phases keep their existing I/O authority.
                match policy.phase {
                    HidPhase::BatchRead => hid.raw_set("read_phase", "batch")?,
                    HidPhase::Readback => hid.raw_set("read_phase", "readback")?,
                    _ => {}
                }
            }
            hid.raw_set("send", scope.create_function(|_, req| access.send(req))?)?;
            hid.set_readonly(true);
            self.lua.set_named_registry_value(ACTIVE_HID, hid.clone())?;
            let result = self.call(function, args(hid));
            let cleared = self.lua.unset_named_registry_value(ACTIVE_HID);
            let result = result?;
            cleared?;
            Ok(result)
        });
        let result = self.result(result, policy.error).and_then(|result| {
            if policy
                .frames
                .is_some_and(|frames| access.next_frame.get() != frames.len())
            {
                return Err(CapabilityError::UnsafeWrite);
            }
            Ok(result)
        });
        let mut transport = access.transport.borrow_mut();
        if let Some(error) = transport.hid_failure() {
            return Err(error);
        }
        match result {
            Ok(result) => {
                transport.complete_hid_phase()?;
                Ok(result)
            }
            Err(CapabilityError::UnsupportedFirmware)
                if direct && policy.phase == HidPhase::Compatibility =>
            {
                // A deliberate refusal still needs a fully resolved query
                // on the current handle and must allow the final recheck.
                transport.complete_hid_phase()?;
                Err(CapabilityError::UnsupportedFirmware)
            }
            Err(error) => {
                let error = if direct && error == CapabilityError::UnsupportedFirmware {
                    policy.error
                } else {
                    error
                };
                transport.halt_hid(error);
                Err(error)
            }
        }
    }
}

fn export(module: &Table, name: &str, required: bool) -> mlua::Result<Option<Function>> {
    match module.raw_get(name)? {
        LuaValue::Function(function) => Ok(Some(function)),
        LuaValue::Nil if !required => Ok(None),
        _ => Err(Error::external(CapabilityError::InvalidDescriptor)),
    }
}

fn keep_safe_globals(globals: &Table) -> mlua::Result<()> {
    // mlua's base globals include a filesystem-backed require even when the
    // optional package library is absent. Keep only this explicit whitelist.
    // Protected calls and coroutines could catch the interrupt repeatedly.
    let mut remove = Vec::new();
    globals.for_each(|key: mlua::String, _: LuaValue| {
        if !matches!(
            key.to_str()?.as_ref(),
            "_G" | "_VERSION"
                | "assert"
                | "error"
                | "getmetatable"
                | "ipairs"
                | "next"
                | "pairs"
                | "rawequal"
                | "rawget"
                | "rawlen"
                | "rawset"
                | "select"
                | "setmetatable"
                | "tonumber"
                | "tostring"
                | "type"
                | "typeof"
                | "unpack"
                | "bit32"
                | "buffer"
                | "math"
                | "string"
                | "table"
                | "utf8"
        ) {
            remove.push(key);
        }
        Ok(())
    })?;
    for name in remove {
        globals.raw_set(name, LuaValue::Nil)?;
    }
    Ok(())
}

fn rigpanel_table(
    lua: &Lua,
    diagnostics: Option<&DiagnosticCollector>,
    direct: bool,
) -> mlua::Result<Table> {
    let rigpanel = lua.create_table_with_capacity(0, 4)?;
    let offline = diagnostics.is_some();
    let log_diagnostics = diagnostics.cloned();
    rigpanel.raw_set(
        "log",
        lua.create_function(move |_, (level, message): (LuaValue, LuaValue)| {
            let LuaValue::String(level) = level else {
                return Err(Error::runtime("invalid RigPanel log level"));
            };
            let level = LogLevel::from_bytes(&level.as_bytes())
                .ok_or_else(|| Error::runtime("invalid RigPanel log level"))?;
            let LuaValue::String(message) = message else {
                return Err(Error::runtime("RigPanel log message must be a string"));
            };
            if let Some(diagnostics) = &log_diagnostics {
                diagnostics.log(level, &message.as_bytes());
            }
            Ok(())
        })?,
    )?;
    rigpanel.raw_set(
        "err",
        lua.create_function(move |_, code: LuaValue| -> mlua::Result<()> {
            let error =
                required_string(code, MAX_VALUE_TEXT_BYTES)
                    .ok()
                    .and_then(|code| match code.as_str() {
                        "constraint_violation" => Some(CapabilityError::ConstraintViolation),
                        "invalid_response" => Some(CapabilityError::InvalidResponse),
                        "unsupported_capability" => Some(CapabilityError::UnsupportedCapability),
                        "unsupported_firmware" => Some(CapabilityError::UnsupportedFirmware),
                        "unsupported_operation" => Some(CapabilityError::UnsupportedOperation),
                        "unsafe_write" => Some(CapabilityError::UnsafeWrite),
                        _ => None,
                    });
            Err(error.map_or_else(
                || Error::runtime("invalid RigPanel error code"),
                |error| {
                    if offline {
                        vm_diagnostics::script_signal(error)
                    } else {
                        Error::external(error)
                    }
                },
            ))
        })?,
    )?;

    let dsp = lua.create_table_with_capacity(0, 1)?;
    dsp.raw_set(
        "peaking_biquad_q2_30",
        lua.create_function(|lua, (band, rate): (LuaValue, LuaValue)| {
            let coefficients = (|| {
                let band = read_band(band)?;
                let rate = integer::<u32>(rate)?;
                band.peaking_biquad_q2_30(rate)
            })()
            .map_err(Error::external)?;
            lua.create_sequence_from(coefficients)
        })?,
    )?;
    dsp.set_readonly(true);
    rigpanel.raw_set("dsp", dsp)?;

    let hid = lua.create_table_with_capacity(0, 3)?;
    let trace = diagnostics.filter(|diagnostics| diagnostics.trace_enabled());
    let query = |method: &'static str| {
        let query_trace = trace.cloned();
        let query_diag = diagnostics.cloned();
        lua.create_function(
            move |lua, args: (LuaValue, LuaValue)| match active_hid(lua, method) {
                Ok(query) => query.call::<Option<Buffer>>(args),
                Err(error) => {
                    record_lua_attempt(query_diag.as_ref(), None, ExchangeKind::Query, &args.0);
                    rejected_hid(query_trace.as_ref(), ExchangeKind::Query, &args.0);
                    Err(error)
                }
            },
        )
    };
    hid.raw_set("query", query("query")?)?;
    if direct {
        hid.raw_set("try_query", query("try_query")?)?;
    }
    let send_trace = trace.cloned();
    let send_diag = diagnostics.cloned();
    hid.raw_set(
        "send",
        lua.create_function(move |lua, req: LuaValue| match active_hid(lua, "send") {
            Ok(send) => send.call::<()>(req),
            Err(error) => {
                record_lua_attempt(send_diag.as_ref(), None, ExchangeKind::Send, &req);
                rejected_hid(send_trace.as_ref(), ExchangeKind::Send, &req);
                Err(error)
            }
        })?,
    )?;
    hid.set_readonly(true);
    rigpanel.raw_set("hid", hid)?;
    rigpanel.set_readonly(true);
    Ok(rigpanel)
}

fn active_hid(lua: &Lua, method: &str) -> mlua::Result<Function> {
    match lua.named_registry_value(ACTIVE_HID)? {
        LuaValue::Table(hid) => hid.raw_get(method),
        _ => Err(Error::external(CapabilityError::PermissionDenied)),
    }
}

#[derive(Clone, Copy)]
pub(crate) struct HidCall<'a> {
    pub(crate) key: &'a SettingKey,
    pub(crate) phase: HidPhase,
    pub(crate) report: HidCollectionSpec,
    pub(crate) binding: [u64; 8],
    pub(crate) frames: Option<&'a [PlannedReport]>,
    pub(crate) preflight: Option<&'a dyn Fn() -> Result<(), CapabilityError>>,
    pub(crate) error: CapabilityError,
}

struct HidAccess<'a, T> {
    transport: RefCell<&'a mut T>,
    policy: HidCall<'a>,
    deadline: Instant,
    next_frame: Cell<usize>,
    diagnostics: Option<&'a DiagnosticCollector>,
    trace: Option<&'a DiagnosticCollector>,
    vm_diagnostics: Option<&'a VmDiagnostics>,
}

impl<T: HidTransport> HidAccess<'_, T> {
    fn query(
        &self,
        lua: &Lua,
        (request, predicate): (LuaValue, LuaValue),
        try_query: bool,
    ) -> mlua::Result<Option<Buffer>> {
        record_lua_attempt(
            self.diagnostics,
            Some(self.policy.phase),
            ExchangeKind::Query,
            &request,
        );
        let mut submitted = false;
        let result = self.query_checked(lua, &request, predicate, try_query, &mut submitted);
        if !submitted {
            rejected_hid(self.trace, ExchangeKind::Query, &request);
        }
        if let Err(error) = &result {
            self.stop(error);
        }
        result
    }

    fn query_checked(
        &self,
        lua: &Lua,
        request: &LuaValue,
        predicate: LuaValue,
        try_query: bool,
        submitted: &mut bool,
    ) -> mlua::Result<Option<Buffer>> {
        let invalid = || Error::external(CapabilityError::InvalidResponse);
        let (LuaValue::Buffer(request), LuaValue::Function(predicate)) = (request, predicate)
        else {
            return Err(invalid());
        };
        let request = output_bytes(request, self.policy.report).map_err(|_| invalid())?;
        // Keep the loan during the match callback. Neither method can reenter
        // transport while a caller is deciding whether to accept a response.
        let mut transport = self
            .transport
            .try_borrow_mut()
            .map_err(|_| Error::external(CapabilityError::PermissionDenied))?;
        self.check_active(&**transport)?;
        transport
            .check_key_query(self.policy.key, &request)
            .map_err(Error::external)?;
        self.check_active(&**transport)?;

        let failure = RefCell::new(None);
        let matches = |reply: &[u8]| {
            if reply.first() != Some(&self.policy.report.input_report_id) {
                return MatchOutcome::Skipped;
            }
            let result = (|| {
                self.check_time()?;
                if reply.len() != usize::from(self.policy.report.input_bytes) {
                    return Err(invalid());
                }
                match vm_diagnostics::call::<LuaValue>(
                    lua,
                    self.vm_diagnostics,
                    &predicate,
                    lua.create_buffer(reply)?,
                )? {
                    LuaValue::Boolean(matches) => Ok(matches),
                    _ => Err(invalid()),
                }
            })();
            match result {
                Ok(true) => MatchOutcome::Hit,
                Ok(false) => MatchOutcome::Rejected,
                Err(error) => {
                    // End the underlying wait at once. No response or error
                    // from the device may turn this into a successful query.
                    *failure.borrow_mut() = Some(error);
                    MatchOutcome::Error
                }
            }
        };
        *submitted = true;
        let reply = transport.query_scoped(&request, &matches, try_query);
        let exchange = reply
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .and_then(|reply| reply.trace_exchange);
        let result = (|| {
            if matches!(reply, Err(CapabilityError::CleanupPending)) {
                return Err(Error::external(CapabilityError::CleanupPending));
            }
            self.check_active(&**transport)?;
            if let Some(error) = failure.into_inner() {
                return Err(error);
            }
            let Some(reply) = reply.map_err(Error::external)? else {
                return Ok(None);
            };
            let reply = reply.bytes;
            if reply.len() != usize::from(self.policy.report.input_bytes)
                || reply.first() != Some(&self.policy.report.input_report_id)
            {
                return Err(invalid());
            }
            lua.create_buffer(reply).map(Some)
        })();
        if result.is_err()
            && let (Some(trace), Some(exchange)) = (self.trace, exchange)
        {
            trace.candidate_failed(exchange);
        }
        result
    }

    fn send(&self, request: LuaValue) -> mlua::Result<()> {
        record_lua_attempt(
            self.diagnostics,
            Some(self.policy.phase),
            ExchangeKind::Send,
            &request,
        );
        let mut submitted = false;
        let result = self.send_checked(&request, &mut submitted);
        if !submitted {
            rejected_hid(self.trace, ExchangeKind::Send, &request);
        }
        if let Err(error) = &result {
            self.stop(error);
        }
        result
    }

    fn stop(&self, error: &Error) {
        if let Ok(mut transport) = self.transport.try_borrow_mut() {
            let error = map_error(error, self.policy.error);
            let error = if error == CapabilityError::UnsupportedFirmware {
                CapabilityError::InvalidResponse
            } else {
                error
            };
            transport.halt_hid(error);
        }
    }

    fn send_checked(&self, request: &LuaValue, submitted: &mut bool) -> mlua::Result<()> {
        let mut transport = self
            .transport
            .try_borrow_mut()
            .map_err(|_| Error::external(CapabilityError::PermissionDenied))?;
        let next = self.next_frame.get();
        let expected = self
            .policy
            .frames
            .ok_or_else(|| Error::external(CapabilityError::PermissionDenied))?
            .get(next)
            .ok_or_else(|| Error::external(CapabilityError::UnsafeWrite))?;
        let LuaValue::Buffer(request) = request else {
            return Err(Error::external(CapabilityError::UnsafeWrite));
        };
        let request = output_bytes(request, self.policy.report).map_err(Error::external)?;
        if request != expected.bytes {
            return Err(Error::external(CapabilityError::UnsafeWrite));
        }
        self.check_active(&**transport)?;
        if next == 0
            && let Some(preflight) = self.policy.preflight
        {
            preflight().map_err(Error::external)?;
        }
        *submitted = true;
        transport.send_planned(expected).map_err(Error::external)?;
        self.next_frame.set(next + 1);
        self.check_active(&**transport)
    }

    fn check_time(&self) -> mlua::Result<()> {
        within_budget(self.deadline).map_err(Error::external)
    }

    fn check_active(&self, transport: &T) -> mlua::Result<()> {
        if let Some(error) = transport.hid_failure() {
            return Err(Error::external(error));
        }
        self.check_time()?;
        if transport.binding() != self.policy.binding {
            return Err(Error::external(CapabilityError::TargetInvalid));
        }
        Ok(())
    }
}

fn record_lua_attempt(
    diagnostics: Option<&DiagnosticCollector>,
    phase: Option<HidPhase>,
    operation: ExchangeKind,
    request: &LuaValue,
) {
    let Some(diagnostics) = diagnostics else {
        return;
    };
    let bytes = match request {
        LuaValue::Buffer(buffer) => {
            let len = buffer.len().min(FRAME_BYTES);
            let mut bytes = vec![0; len];
            let _ = buffer.clone().cursor().read_exact(&mut bytes);
            bytes
        }
        _ => Vec::new(),
    };
    diagnostics.record_attempt(phase, operation, bytes);
}

fn rejected_hid(trace: Option<&DiagnosticCollector>, operation: ExchangeKind, request: &LuaValue) {
    let Some(trace) = trace else {
        return;
    };
    let exchange = trace.next_exchange();
    trace.event(trace.stamp(), exchange, None, false, || {
        let frame = match request {
            LuaValue::Buffer(buffer) => {
                let len = buffer.len();
                let mut bytes = [0; FRAME_BYTES];
                let prefix = &mut bytes[..len.min(FRAME_BYTES)];
                buffer
                    .clone()
                    .cursor()
                    .read_exact(prefix)
                    .expect("known length");
                Frame::from_prefix(len, prefix)
            }
            _ => Frame::from_bytes(&[]),
        };
        TraceKind::Output {
            operation,
            frame,
            expected: None,
            submitted: false,
        }
    });
}

fn within_budget(deadline: Instant) -> Result<(), CapabilityError> {
    if Instant::now() >= deadline {
        Err(CapabilityError::TimedOut)
    } else {
        Ok(())
    }
}

fn map_error(error: &Error, fallback: CapabilityError) -> CapabilityError {
    for cause in error.chain() {
        if let Some(&error) = cause.downcast_ref::<CapabilityError>() {
            return error;
        }
        if matches!(cause.downcast_ref::<Error>(), Some(Error::MemoryError(_))) {
            return CapabilityError::ResponseTooLarge;
        }
    }
    fallback
}

fn output_bytes(buffer: &Buffer, report: HidCollectionSpec) -> Result<Vec<u8>, CapabilityError> {
    if !(1..=usize::from(report.output_bytes)).contains(&buffer.len())
        || buffer.read_bytes::<1>(0)[0] != report.output_report_id
    {
        return Err(CapabilityError::UnsafeWrite);
    }
    Ok(buffer.to_vec())
}

pub(crate) fn read_frames(
    value: LuaValue,
    report: HidCollectionSpec,
    direct: bool,
) -> Result<Vec<PlannedReport>, CapabilityError> {
    array(value, 1, MAX_OUTPUT_FRAMES, |value| {
        let (buffer, after_ms) = match value {
            LuaValue::Buffer(buffer) => (buffer, 0),
            value if direct => planned_report(value)?,
            _ => return Err(CapabilityError::UnsafeWrite),
        };
        Ok(PlannedReport {
            bytes: output_bytes(&buffer, report)?,
            after_ms,
        })
    })
    .and_then(|reports| {
        let total = reports
            .iter()
            .map(|report| u16::from(report.after_ms))
            .sum::<u16>();
        if total > 500 {
            return Err(CapabilityError::UnsafeWrite);
        }
        Ok(reports)
    })
    .map_err(|_| CapabilityError::UnsafeWrite)
}

fn planned_report(value: LuaValue) -> Result<(Buffer, u8), CapabilityError> {
    let table = plain_table(value)?;
    let mut report = None;
    let mut after_ms = 0;
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (key, value) = pair.map_err(|_| CapabilityError::UnsafeWrite)?;
        match required_string(key, 8)?.as_str() {
            "report" => {
                let LuaValue::Buffer(value) = value else {
                    return Err(CapabilityError::UnsafeWrite);
                };
                report = Some(value);
            }
            "after_ms" => {
                after_ms = integer(value)?;
                if after_ms > 50 {
                    return Err(CapabilityError::UnsafeWrite);
                }
            }
            _ => return Err(CapabilityError::UnsafeWrite),
        }
    }
    Ok((report.ok_or(CapabilityError::UnsafeWrite)?, after_ms))
}

pub(crate) fn write_frames(lua: &Lua, frames: &[PlannedReport]) -> mlua::Result<Table> {
    let table = lua.create_table_with_capacity(frames.len(), 0)?;
    for (index, frame) in frames.iter().enumerate() {
        table.raw_set(index + 1, lua.create_buffer(&frame.bytes)?)?;
    }
    table.set_readonly(true);
    Ok(table)
}

fn plain_table(value: LuaValue) -> Result<Table, CapabilityError> {
    match value {
        LuaValue::Table(table) if !table.has_metatable() => Ok(table),
        _ => Err(CapabilityError::ConstraintViolation),
    }
}

fn array<T>(
    value: LuaValue,
    min: usize,
    max: usize,
    mut read_item: impl FnMut(LuaValue) -> Result<T, CapabilityError>,
) -> Result<Vec<T>, CapabilityError> {
    let table = plain_table(value)?;
    let count = table.raw_len();
    if !(min..=max).contains(&count) {
        return Err(CapabilityError::ConstraintViolation);
    }
    let mut visited = 0;
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (index, _) = pair.map_err(|_| CapabilityError::ConstraintViolation)?;
        if !(1..=count).contains(&integer::<usize>(index)?) {
            return Err(CapabilityError::ConstraintViolation);
        }
        visited += 1;
        if visited > count {
            return Err(CapabilityError::ConstraintViolation);
        }
    }
    if visited != count {
        return Err(CapabilityError::ConstraintViolation);
    }
    (1..=count)
        .map(|index| {
            read_item(
                table
                    .raw_get(index)
                    .map_err(|_| CapabilityError::ConstraintViolation)?,
            )
        })
        .collect()
}

fn record<const N: usize>(
    value: LuaValue,
    fields: [&str; N],
) -> Result<[LuaValue; N], CapabilityError> {
    let table = plain_table(value)?;
    let mut values = [const { LuaValue::Nil }; N];
    let mut visited = 0;
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (key, value) = pair.map_err(|_| CapabilityError::ConstraintViolation)?;
        let LuaValue::String(key) = key else {
            return Err(CapabilityError::ConstraintViolation);
        };
        let key = key
            .to_str()
            .map_err(|_| CapabilityError::ConstraintViolation)?;
        let position = fields
            .iter()
            .position(|name| *name == key.as_ref())
            .ok_or(CapabilityError::ConstraintViolation)?;
        values[position] = value;
        visited += 1;
    }
    if visited != N {
        return Err(CapabilityError::ConstraintViolation);
    }
    Ok(values)
}

pub(crate) fn required_string(value: LuaValue, max: usize) -> Result<String, CapabilityError> {
    let LuaValue::String(text) = value else {
        return Err(CapabilityError::ConstraintViolation);
    };
    if text.as_bytes().len() > max {
        return Err(CapabilityError::ConstraintViolation);
    }
    let text = text
        .to_str()
        .map_err(|_| CapabilityError::ConstraintViolation)?;
    Ok(text.to_string())
}

pub(crate) fn read_text(value: LuaValue) -> Result<String, CapabilityError> {
    required_string(value, MAX_VALUE_TEXT_BYTES)
}

pub(crate) fn integer<T: TryFrom<i64>>(value: LuaValue) -> Result<T, CapabilityError> {
    // Luau only has IEEE 754 numbers. mlua may represent an integral number
    // as Value::Integer even when it lies outside the safe precision range.
    let number = match value {
        LuaValue::Integer(value) => value as f64,
        LuaValue::Number(value) => value,
        _ => return Err(CapabilityError::ConstraintViolation),
    };
    if number.fract() != 0.0 || number.abs() > MAX_SAFE_INTEGER as f64 {
        return Err(CapabilityError::ConstraintViolation);
    }
    T::try_from(number as i64).map_err(|_| CapabilityError::ConstraintViolation)
}

fn read_band(value: LuaValue) -> Result<EqBand, CapabilityError> {
    let [frequency, gain, q] = record(value, ["frequency_hz", "gain_cdb", "q_centi"])?;
    Ok(EqBand {
        frequency_hz: integer(frequency)?,
        gain_cdb: integer(gain)?,
        q_centi: integer(q)?,
    })
}

pub(crate) fn read_curve(value: LuaValue) -> Result<EqCurve, CapabilityError> {
    let [bands, preamp] = record(value, ["bands", "preamp_db"])?;
    Ok(EqCurve {
        bands: array(bands, 10, 10, read_band)?
            .try_into()
            .map_err(|_| CapabilityError::ConstraintViolation)?,
        preamp_db: integer(preamp)?,
    })
}

pub(crate) fn read_battery(
    value: LuaValue,
) -> Result<rigpanel_plugin_api::BatteryReading, CapabilityError> {
    let [percent, charging] = record(value, ["percent", "charging"])?;
    let LuaValue::Boolean(charging) = charging else {
        return Err(CapabilityError::ConstraintViolation);
    };
    rigpanel_plugin_api::BatteryReading::new(integer(percent)?, charging)
}

#[derive(Clone, Copy)]
pub(crate) enum Context {
    Number(u64),
    Bytes(u64),
}

impl Context {
    pub(crate) fn read(value: LuaValue) -> Result<Option<Self>, CapabilityError> {
        match value {
            LuaValue::Nil => Ok(None),
            LuaValue::Buffer(bytes) if bytes.len() == 8 => {
                Ok(Some(Self::Bytes(u64::from_le_bytes(bytes.read_bytes(0)))))
            }
            number => integer(number).map(Self::Number).map(Some),
        }
    }

    pub(crate) fn value(self) -> u64 {
        match self {
            Self::Number(value) | Self::Bytes(value) => value,
        }
    }

    pub(crate) fn to_luau(self, lua: &Lua) -> mlua::Result<LuaValue> {
        match self {
            Self::Number(value) => Ok(LuaValue::Number(value as f64)),
            Self::Bytes(value) => Ok(LuaValue::Buffer(lua.create_buffer(value.to_le_bytes())?)),
        }
    }
}

pub(crate) fn to_luau(lua: &Lua, value: &Value) -> mlua::Result<LuaValue> {
    match value {
        Value::Bool(value) => Ok(LuaValue::Boolean(*value)),
        Value::Integer(value) if (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(value) => {
            Ok(LuaValue::Number(*value as f64))
        }
        Value::HalfDecibel(ticks) => Ok(LuaValue::Number(f64::from(*ticks))),
        Value::Choice(text) | Value::FirmwareVersion(text) => {
            Ok(LuaValue::String(lua.create_string(text)?))
        }
        Value::Peq(curve) => {
            let bands = lua.create_table_with_capacity(curve.bands.len(), 0)?;
            for (index, band) in curve.bands.iter().enumerate() {
                let fields = lua.create_table_with_capacity(0, 3)?;
                fields.raw_set("frequency_hz", band.frequency_hz)?;
                fields.raw_set("gain_cdb", band.gain_cdb)?;
                fields.raw_set("q_centi", band.q_centi)?;
                bands.raw_set(index + 1, fields)?;
            }
            let value = lua.create_table_with_capacity(0, 2)?;
            value.raw_set("bands", bands)?;
            value.raw_set("preamp_db", curve.preamp_db)?;
            Ok(LuaValue::Table(value))
        }
        _ => Err(Error::external(CapabilityError::ConstraintViolation)),
    }
}
