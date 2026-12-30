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
use rigpanel_plugin_api::{
    CanonicalInputId, CapabilityError, EqBand, EqCurve, HidCollectionRole, HidCollectionSpec,
    MacroHidAction, MacroTriggerMode, NamedHidCollection, OnboardMacroIr, PatchSelector,
    SettingKey, TriggerBindingValue, Value, ValueSpecView,
};
use std::cell::{Cell, RefCell};
use std::io::Read as _;
use std::time::Instant;

const MEMORY_LIMIT: usize = 16 * 1024 * 1024;
const ACTIVE_HID: &str = "rigpanel.current_hid";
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
    pub(crate) on_report: Option<Function>,
    pub(crate) sub_device_probe: Option<Function>,
    pub(crate) v4_collections: Vec<NamedHidCollection>,
    pub(crate) lua: Lua,
    pub(crate) deadline: Instant,
    diagnostics: Option<DiagnosticCollector>,
    vm_diagnostics: Option<VmDiagnostics>,
}

impl Runtime {
    #[allow(dead_code)]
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
            true,
            Vec::new(),
        )
    }

    /// Construct a brand-new sandboxed VM from cached precompiled bytecode so
    /// every transaction starts with completely reset globals and upvalues.
    #[allow(dead_code)]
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
            true,
            Vec::new(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_with_collections(
        source: Option<&str>,
        bytecode: Option<&[u8]>,
        layout: (&'static str, u32),
        deadline: Instant,
        diagnostics: Option<DiagnosticCollector>,
        direct: bool,
        requires_encode: bool,
        require_read: bool,
        v4_collections: Vec<NamedHidCollection>,
    ) -> Result<Self, CapabilityError> {
        let chunk = match (bytecode, source) {
            (Some(bytes), _) => SourceChunk::Binary(bytes),
            (None, Some(text)) => SourceChunk::Text(text),
            (None, None) => return Err(CapabilityError::InvalidDescriptor),
        };
        Self::new_inner(
            chunk,
            layout,
            deadline,
            diagnostics,
            direct,
            requires_encode,
            require_read,
            v4_collections,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn new_inner(
        chunk: SourceChunk<'_>,
        layout: (&'static str, u32),
        deadline: Instant,
        diagnostics: Option<DiagnosticCollector>,
        direct: bool,
        requires_encode: bool,
        require_read: bool,
        v4_collections: Vec<NamedHidCollection>,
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
            require_read,
            v4_collections,
        );
        within_budget(deadline)?;
        result.map_err(|error| map_error(&error, CapabilityError::InvalidDescriptor))
    }

    #[allow(clippy::too_many_arguments)]
    fn initialize(
        chunk: SourceChunk<'_>,
        layout: (&'static str, u32),
        deadline: Instant,
        diagnostics: Option<DiagnosticCollector>,
        direct: bool,
        requires_encode: bool,
        require_read: bool,
        v4_collections: Vec<NamedHidCollection>,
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
            rigpanel_table(
                &lua,
                diagnostics.as_ref(),
                direct,
                !v4_collections.is_empty(),
            )?,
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
        let read = export(&module, "read", require_read)?
            .unwrap_or_else(|| lua.load("return function() end").eval().unwrap());
        let encode = export(&module, "encode", requires_encode)?;
        let write = export(&module, "write", false)?;
        let on_report = export(&module, "on_report", false)?;
        let sub_device_probe = export(&module, "sub_device_probe", false)?;
        Ok(Self {
            inspect,
            write_support,
            read,
            encode,
            write,
            on_report,
            sub_device_probe,
            v4_collections,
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
        let has_v4_collections = !self.v4_collections.is_empty();
        let result = self.lua.scope(|scope| {
            let hid = self.lua.create_table_with_capacity(0, 5)?;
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
            if policy.read_only {
                hid.raw_set(
                    "send",
                    scope.create_function(|_, _: mlua::MultiValue| -> mlua::Result<()> {
                        Err(Error::external(CapabilityError::PermissionDenied))
                    })?,
                )?;
            } else {
                hid.raw_set("send", scope.create_function(|_, req| access.send(req))?)?;
            }
            if has_v4_collections {
                // Pre-build at most MAX_HID_COLLECTIONS_V4 (4) scoped handles inside
                // this single `lua.scope` so every handle is strictly lifetime-bounded
                // and invalidated when the callback exits (zero unsafe).
                let handles = self
                    .lua
                    .create_table_with_capacity(0, self.v4_collections.len())?;
                for col in &self.v4_collections {
                    let handle = access.build_collection_handle(&self.lua, scope, col)?;
                    handles.raw_set(col.alias.as_str(), handle)?;
                }
                handles.set_readonly(true);
                hid.raw_set(
                    "open",
                    scope.create_function(move |_, alias: LuaValue| {
                        let alias_str = required_string(alias, 64).map_err(Error::external)?;
                        match handles.raw_get::<LuaValue>(alias_str.as_str())? {
                            LuaValue::Table(handle) => Ok(handle),
                            _ => Err(Error::external(CapabilityError::PermissionDenied)),
                        }
                    })?,
                )?;
            }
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
                if direct
                    && matches!(
                        policy.phase,
                        HidPhase::Compatibility | HidPhase::Read | HidPhase::BatchRead
                    ) =>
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
    enable_v4_open: bool,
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
    if enable_v4_open {
        hid.raw_set(
            "open",
            lua.create_function(move |lua, alias: LuaValue| {
                let open = active_hid(lua, "open")?;
                open.call::<Table>(alias)
            })?,
        )?;
    }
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
    pub(crate) read_only: bool,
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

impl<'a, T: HidTransport> HidAccess<'a, T> {
    fn build_collection_handle<'lua, 'scope>(
        &'scope self,
        lua: &'lua Lua,
        scope: &'lua mlua::Scope<'lua, 'scope>,
        col: &NamedHidCollection,
    ) -> mlua::Result<Table> {
        let is_read_only = self.policy.read_only
            || col.role == HidCollectionRole::EventPush
            || col.output_bytes == 0;
        let role_name = match col.role {
            HidCollectionRole::Control => "control",
            HidCollectionRole::EventPush => "event_push",
            HidCollectionRole::Auxiliary => "auxiliary",
        };
        let handle = lua.create_table_with_capacity(0, 6)?;
        handle.raw_set("alias", col.alias.as_str())?;
        handle.raw_set("role", role_name)?;
        handle.raw_set("read_only", is_read_only)?;
        let col_clone = col.clone();
        let col_is_control = col.role == HidCollectionRole::Control;
        let col_forbid_io = col.role == HidCollectionRole::EventPush || col.output_bytes == 0;
        if col_forbid_io {
            let deny_q = scope.create_function(|_, _: mlua::MultiValue| -> mlua::Result<()> {
                Err(Error::external(CapabilityError::PermissionDenied))
            })?;
            handle.raw_set("query", deny_q.clone())?;
            handle.raw_set("try_query", deny_q.clone())?;
            handle.raw_set("send", deny_q)?;
        } else {
            let q_col = col_clone.clone();
            handle.raw_set(
                "query",
                scope.create_function(move |lua, args| {
                    if col_is_control {
                        self.query(lua, args, false)
                    } else {
                        self.query_named(lua, &q_col, args, false)
                    }
                })?,
            )?;
            if self.transport.borrow().is_direct() {
                let tq_col = col_clone.clone();
                handle.raw_set(
                    "try_query",
                    scope.create_function(move |lua, args| {
                        if col_is_control {
                            self.query(lua, args, true)
                        } else {
                            self.query_named(lua, &tq_col, args, true)
                        }
                    })?,
                )?;
            }
            if is_read_only {
                handle.raw_set(
                    "send",
                    scope.create_function(|_, _: mlua::MultiValue| -> mlua::Result<()> {
                        Err(Error::external(CapabilityError::PermissionDenied))
                    })?,
                )?;
            } else {
                let s_col = col_clone;
                handle.raw_set(
                    "send",
                    scope.create_function(move |_, req: LuaValue| {
                        if col_is_control {
                            self.send(req)
                        } else {
                            self.send_named(&s_col, req)
                        }
                    })?,
                )?;
            }
        }
        handle.set_readonly(true);
        Ok(handle)
    }

    fn query_named(
        &self,
        lua: &Lua,
        col: &NamedHidCollection,
        (request, predicate): (LuaValue, LuaValue),
        try_query: bool,
    ) -> mlua::Result<Option<Buffer>> {
        let result = self.query_named_inner(lua, col, (request, predicate), try_query);
        if let Err(error) = &result {
            self.stop(error);
        }
        result
    }

    fn query_named_inner(
        &self,
        lua: &Lua,
        col: &NamedHidCollection,
        (request, predicate): (LuaValue, LuaValue),
        try_query: bool,
    ) -> mlua::Result<Option<Buffer>> {
        let invalid = || Error::external(CapabilityError::InvalidResponse);
        let (LuaValue::Buffer(request), LuaValue::Function(predicate)) = (request, predicate)
        else {
            return Err(invalid());
        };
        let allowed_out = col.effective_output_report_ids();
        let allowed_in = col.effective_input_report_ids();
        if request.is_empty()
            || request.len() > usize::from(col.output_bytes)
            || !allowed_out.contains(&request.read_bytes::<1>(0)[0])
        {
            return Err(invalid());
        }
        let req_bytes = request.to_vec();
        let mut transport = self
            .transport
            .try_borrow_mut()
            .map_err(|_| Error::external(CapabilityError::PermissionDenied))?;
        self.check_active(&**transport)?;
        if !transport.has_collection(&col.alias) {
            return Err(Error::external(CapabilityError::PermissionDenied));
        }
        let failure = RefCell::new(None);
        let matches = |reply: &[u8]| {
            if !reply.first().is_some_and(|id| allowed_in.contains(id)) {
                return MatchOutcome::Skipped;
            }
            let result = (|| {
                self.check_time()?;
                if reply.len() != usize::from(col.input_bytes) {
                    return Err(invalid());
                }
                match vm_diagnostics::call::<LuaValue>(
                    lua,
                    self.vm_diagnostics,
                    &predicate,
                    lua.create_buffer(reply)?,
                )? {
                    LuaValue::Boolean(m) => Ok(m),
                    _ => Err(invalid()),
                }
            })();
            match result {
                Ok(true) => MatchOutcome::Hit,
                Ok(false) => MatchOutcome::Rejected,
                Err(error) => {
                    *failure.borrow_mut() = Some(error);
                    MatchOutcome::Error
                }
            }
        };
        let reply = transport.query_collection(&col.alias, &req_bytes, &matches, try_query);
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
        if reply.bytes.len() != usize::from(col.input_bytes)
            || !reply
                .bytes
                .first()
                .is_some_and(|id| allowed_in.contains(id))
        {
            return Err(invalid());
        }
        lua.create_buffer(reply.bytes).map(Some)
    }

    fn send_named(&self, col: &NamedHidCollection, request: LuaValue) -> mlua::Result<()> {
        if self.policy.read_only {
            return Err(Error::external(CapabilityError::PermissionDenied));
        }
        let result = self.send_named_checked(col, &request);
        if let Err(error) = &result {
            self.stop(error);
        }
        result
    }

    fn send_named_checked(&self, col: &NamedHidCollection, request: &LuaValue) -> mlua::Result<()> {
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
        let allowed_out = col.effective_output_report_ids();
        if request.is_empty()
            || request.len() > usize::from(col.output_bytes)
            || !allowed_out.contains(&request.read_bytes::<1>(0)[0])
        {
            return Err(Error::external(CapabilityError::UnsafeWrite));
        }
        let req_bytes = request.to_vec();
        if req_bytes != expected.bytes {
            return Err(Error::external(CapabilityError::UnsafeWrite));
        }
        self.check_active(&**transport)?;
        if !transport.has_collection(&col.alias) {
            return Err(Error::external(CapabilityError::PermissionDenied));
        }
        if next == 0
            && let Some(preflight) = self.policy.preflight
        {
            preflight().map_err(Error::external)?;
        }
        transport
            .send_collection(&col.alias, expected)
            .map_err(Error::external)?;
        self.next_frame.set(next + 1);
        self.check_active(&**transport)
    }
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
        if self.policy.read_only {
            return Err(Error::external(CapabilityError::PermissionDenied));
        }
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
    budget: crate::direct::WriteBudget,
) -> Result<Vec<PlannedReport>, CapabilityError> {
    array(value, 1, budget.max_write_frames, |value| {
        let (buffer, after_ms) = match value {
            LuaValue::Buffer(buffer) => (buffer, 0),
            value if direct => planned_report(value, budget.max_frame_after_ms)?,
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
        if total > budget.max_plan_wait_ms {
            return Err(CapabilityError::UnsafeWrite);
        }
        Ok(reports)
    })
    .map_err(|_| CapabilityError::UnsafeWrite)
}

fn planned_report(value: LuaValue, max_after_ms: u8) -> Result<(Buffer, u8), CapabilityError> {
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
                if after_ms > max_after_ms {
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

pub(crate) fn read_record(
    fields: &[(&str, rigpanel_plugin_api::ValueSpec)],
    value: LuaValue,
) -> Result<Value, CapabilityError> {
    let table = plain_table(value)?;
    let mut out = std::collections::BTreeMap::new();
    let mut visited = 0;
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (key, value) = pair.map_err(|_| CapabilityError::ConstraintViolation)?;
        let key_str = required_string(key, MAX_VALUE_TEXT_BYTES)?;
        let (_, spec) = fields
            .iter()
            .find(|(name, _)| *name == key_str.as_str())
            .ok_or(CapabilityError::ConstraintViolation)?;
        let decoded = read_typed_value(spec.view(), value)?;
        if out.insert(key_str, decoded).is_some() {
            return Err(CapabilityError::ConstraintViolation);
        }
        visited += 1;
    }
    if visited != fields.len() {
        return Err(CapabilityError::ConstraintViolation);
    }
    Ok(Value::Record(out))
}

fn read_typed_value(spec: ValueSpecView<'_>, value: LuaValue) -> Result<Value, CapabilityError> {
    match (spec, value) {
        (ValueSpecView::Bool, LuaValue::Boolean(value)) => Ok(Value::Bool(value)),
        (
            ValueSpecView::Integer {
                unit: rigpanel_plugin_api::Unit::HalfDecibel,
                ..
            },
            value,
        ) => integer(value).map(Value::HalfDecibel),
        (ValueSpecView::Integer { .. }, value) => integer(value).map(Value::Integer),
        (ValueSpecView::Choice(_), value) => read_text(value).map(Value::Choice),
        (ValueSpecView::FirmwareVersion, value) => read_text(value).map(Value::FirmwareVersion),
        (ValueSpecView::Peq, value) => read_curve(value).map(Value::Peq),
        (ValueSpecView::Record(fields), value) => read_record(fields, value),
        (ValueSpecView::TriggerBinding, value) => {
            read_trigger_binding(value).map(Value::TriggerBinding)
        }
        (ValueSpecView::OnboardMacro, value) => read_onboard_macro(value).map(Value::OnboardMacro),
        _ => Err(CapabilityError::ConstraintViolation),
    }
}

pub(crate) fn read_trigger_binding(
    value: LuaValue,
) -> Result<TriggerBindingValue, CapabilityError> {
    let table = plain_table(value)?;
    let kind = required_string(
        table
            .raw_get("kind")
            .map_err(|_| CapabilityError::ConstraintViolation)?,
        32,
    )?;
    let count = table.pairs::<LuaValue, LuaValue>().count();
    let binding = match kind.as_str() {
        "disabled" if count == 1 => TriggerBindingValue::Disabled,
        "passthrough" if count == 1 => TriggerBindingValue::Passthrough,
        "input" if count == 2 => TriggerBindingValue::Input {
            input: CanonicalInputId::parse(&required_string(
                table
                    .raw_get("input")
                    .map_err(|_| CapabilityError::ConstraintViolation)?,
                48,
            )?)?,
        },
        "macro_slot" if count == 2 => TriggerBindingValue::MacroSlot {
            slot: integer(
                table
                    .raw_get("slot")
                    .map_err(|_| CapabilityError::ConstraintViolation)?,
            )?,
        },
        "layer_momentary" if count == 2 => TriggerBindingValue::LayerMomentary {
            layer: integer(
                table
                    .raw_get("layer")
                    .map_err(|_| CapabilityError::ConstraintViolation)?,
            )?,
        },
        "layer_toggle" if count == 2 => TriggerBindingValue::LayerToggle {
            layer: integer(
                table
                    .raw_get("layer")
                    .map_err(|_| CapabilityError::ConstraintViolation)?,
            )?,
        },
        _ => return Err(CapabilityError::ConstraintViolation),
    };
    binding.validate()?;
    Ok(binding)
}

fn read_macro_trigger_mode(value: LuaValue) -> Result<MacroTriggerMode, CapabilityError> {
    match required_string(value, 32)?.as_str() {
        "once_on_press" => Ok(MacroTriggerMode::OnceOnPress),
        "hold_repeat" => Ok(MacroTriggerMode::HoldRepeat),
        "toggle_repeat" => Ok(MacroTriggerMode::ToggleRepeat),
        "toggle_any_key" => Ok(MacroTriggerMode::ToggleAnyKey),
        "repeat_count" => Ok(MacroTriggerMode::RepeatCount),
        "while_held" => Ok(MacroTriggerMode::WhileHeld),
        "on_release" => Ok(MacroTriggerMode::OnRelease),
        _ => Err(CapabilityError::ConstraintViolation),
    }
}

fn read_macro_hid_action(value: LuaValue) -> Result<MacroHidAction, CapabilityError> {
    let table = plain_table(value)?;
    let op = required_string(
        table
            .raw_get("op")
            .map_err(|_| CapabilityError::ConstraintViolation)?,
        32,
    )?;
    let mut keys = Vec::new();
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (k, _) = pair.map_err(|_| CapabilityError::ConstraintViolation)?;
        keys.push(required_string(k, 32)?);
    }
    let only_allowed = |allowed: &[&str]| keys.iter().all(|k| allowed.contains(&k.as_str()));
    let opt_u32 = |name: &str| -> Result<Option<u32>, CapabilityError> {
        match table
            .raw_get::<LuaValue>(name)
            .map_err(|_| CapabilityError::ConstraintViolation)?
        {
            LuaValue::Nil => Ok(None),
            other => integer(other).map(Some),
        }
    };
    let opt_i16 = |name: &str| -> Result<i16, CapabilityError> {
        match table
            .raw_get::<LuaValue>(name)
            .map_err(|_| CapabilityError::ConstraintViolation)?
        {
            LuaValue::Nil => Ok(0),
            other => integer(other),
        }
    };
    let req_input = || -> Result<CanonicalInputId, CapabilityError> {
        CanonicalInputId::parse(&required_string(
            table
                .raw_get("input")
                .map_err(|_| CapabilityError::ConstraintViolation)?,
            48,
        )?)
    };
    let action = match op.as_str() {
        "key_down" if only_allowed(&["op", "input"]) => MacroHidAction::KeyDown {
            input: req_input()?,
        },
        "key_up" if only_allowed(&["op", "input"]) => MacroHidAction::KeyUp {
            input: req_input()?,
        },
        "key_tap" if only_allowed(&["op", "input", "hold_ms"]) => MacroHidAction::KeyTap {
            input: req_input()?,
            hold_ms: opt_u32("hold_ms")?,
        },
        "mouse_down" if only_allowed(&["op", "input"]) => MacroHidAction::MouseDown {
            input: req_input()?,
        },
        "mouse_up" if only_allowed(&["op", "input"]) => MacroHidAction::MouseUp {
            input: req_input()?,
        },
        "mouse_click" if only_allowed(&["op", "input", "hold_ms"]) => MacroHidAction::MouseClick {
            input: req_input()?,
            hold_ms: opt_u32("hold_ms")?,
        },
        "mouse_move_rel" if only_allowed(&["op", "dx", "dy"]) => MacroHidAction::MouseMoveRel {
            dx: integer(
                table
                    .raw_get("dx")
                    .map_err(|_| CapabilityError::ConstraintViolation)?,
            )?,
            dy: integer(
                table
                    .raw_get("dy")
                    .map_err(|_| CapabilityError::ConstraintViolation)?,
            )?,
        },
        "mouse_wheel" if only_allowed(&["op", "delta_x", "delta_y"]) => {
            MacroHidAction::MouseWheel {
                delta_x: opt_i16("delta_x")?,
                delta_y: opt_i16("delta_y")?,
            }
        }
        "delay" if only_allowed(&["op", "ms"]) => MacroHidAction::Delay {
            ms: integer(
                table
                    .raw_get("ms")
                    .map_err(|_| CapabilityError::ConstraintViolation)?,
            )?,
        },
        _ => return Err(CapabilityError::ConstraintViolation),
    };
    action.validate()?;
    Ok(action)
}

pub(crate) fn read_onboard_macro(value: LuaValue) -> Result<OnboardMacroIr, CapabilityError> {
    let table = plain_table(value)?;
    let mut ir_version = None;
    let mut trigger_mode = None;
    let mut repeat_interval_ms = None;
    let mut repeat_count = None;
    let mut events = None;
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (key, value) = pair.map_err(|_| CapabilityError::ConstraintViolation)?;
        match required_string(key, 32)?.as_str() {
            "ir_version" => ir_version = Some(integer(value)?),
            "trigger_mode" => trigger_mode = Some(read_macro_trigger_mode(value)?),
            "repeat_interval_ms" => repeat_interval_ms = Some(integer(value)?),
            "repeat_count" => repeat_count = Some(integer(value)?),
            "events" => {
                events = Some(array(
                    value,
                    1,
                    usize::from(rigpanel_plugin_api::MAX_ONBOARD_MACRO_EVENTS),
                    read_macro_hid_action,
                )?)
            }
            _ => return Err(CapabilityError::ConstraintViolation),
        }
    }
    let ir = OnboardMacroIr {
        ir_version: ir_version.ok_or(CapabilityError::ConstraintViolation)?,
        trigger_mode: trigger_mode.ok_or(CapabilityError::ConstraintViolation)?,
        repeat_interval_ms,
        repeat_count,
        events: events.ok_or(CapabilityError::ConstraintViolation)?,
    };
    ir.validate_standalone()?;
    Ok(ir)
}

pub(crate) fn selector_to_luau(
    lua: &Lua,
    selector: Option<&PatchSelector>,
) -> mlua::Result<LuaValue> {
    let Some(selector) = selector else {
        return Ok(LuaValue::Nil);
    };
    let table = lua.create_table_with_capacity(0, 4)?;
    match selector {
        PatchSelector::Profile { index } => {
            table.raw_set("kind", "profile")?;
            table.raw_set("index", *index)?;
        }
        PatchSelector::Trigger {
            input,
            profile,
            layer,
        } => {
            table.raw_set("kind", "trigger")?;
            table.raw_set("input", input.as_str())?;
            if let Some(profile) = profile {
                table.raw_set("profile", *profile)?;
            }
            if let Some(layer) = layer {
                table.raw_set("layer", *layer)?;
            }
        }
        PatchSelector::MacroSlot { slot, profile } => {
            table.raw_set("kind", "macro_slot")?;
            table.raw_set("slot", *slot)?;
            if let Some(profile) = profile {
                table.raw_set("profile", *profile)?;
            }
        }
        PatchSelector::Band { index } => {
            table.raw_set("kind", "band")?;
            table.raw_set("index", *index)?;
        }
        PatchSelector::Stage { index } => {
            table.raw_set("kind", "stage")?;
            table.raw_set("index", *index)?;
        }
        PatchSelector::Layer { index } => {
            table.raw_set("kind", "layer")?;
            table.raw_set("index", *index)?;
        }
    }
    table.set_readonly(true);
    Ok(LuaValue::Table(table))
}

fn macro_trigger_mode_str(mode: MacroTriggerMode) -> &'static str {
    match mode {
        MacroTriggerMode::OnceOnPress => "once_on_press",
        MacroTriggerMode::HoldRepeat => "hold_repeat",
        MacroTriggerMode::ToggleRepeat => "toggle_repeat",
        MacroTriggerMode::ToggleAnyKey => "toggle_any_key",
        MacroTriggerMode::RepeatCount => "repeat_count",
        MacroTriggerMode::WhileHeld => "while_held",
        MacroTriggerMode::OnRelease => "on_release",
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
        Value::Record(fields) => {
            let table = lua.create_table_with_capacity(0, fields.len())?;
            for (key, item) in fields {
                table.raw_set(key.as_str(), to_luau(lua, item)?)?;
            }
            Ok(LuaValue::Table(table))
        }
        Value::TriggerBinding(binding) => {
            let table = lua.create_table_with_capacity(0, 2)?;
            match binding {
                TriggerBindingValue::Disabled => table.raw_set("kind", "disabled")?,
                TriggerBindingValue::Passthrough => table.raw_set("kind", "passthrough")?,
                TriggerBindingValue::Input { input } => {
                    table.raw_set("kind", "input")?;
                    table.raw_set("input", input.as_str())?;
                }
                TriggerBindingValue::MacroSlot { slot } => {
                    table.raw_set("kind", "macro_slot")?;
                    table.raw_set("slot", *slot)?;
                }
                TriggerBindingValue::LayerMomentary { layer } => {
                    table.raw_set("kind", "layer_momentary")?;
                    table.raw_set("layer", *layer)?;
                }
                TriggerBindingValue::LayerToggle { layer } => {
                    table.raw_set("kind", "layer_toggle")?;
                    table.raw_set("layer", *layer)?;
                }
            }
            Ok(LuaValue::Table(table))
        }
        Value::OnboardMacro(ir) => {
            let events = lua.create_table_with_capacity(ir.events.len(), 0)?;
            for (index, event) in ir.events.iter().enumerate() {
                let row = lua.create_table_with_capacity(0, 3)?;
                match event {
                    MacroHidAction::KeyDown { input } => {
                        row.raw_set("op", "key_down")?;
                        row.raw_set("input", input.as_str())?;
                    }
                    MacroHidAction::KeyUp { input } => {
                        row.raw_set("op", "key_up")?;
                        row.raw_set("input", input.as_str())?;
                    }
                    MacroHidAction::KeyTap { input, hold_ms } => {
                        row.raw_set("op", "key_tap")?;
                        row.raw_set("input", input.as_str())?;
                        if let Some(ms) = hold_ms {
                            row.raw_set("hold_ms", *ms)?;
                        }
                    }
                    MacroHidAction::MouseDown { input } => {
                        row.raw_set("op", "mouse_down")?;
                        row.raw_set("input", input.as_str())?;
                    }
                    MacroHidAction::MouseUp { input } => {
                        row.raw_set("op", "mouse_up")?;
                        row.raw_set("input", input.as_str())?;
                    }
                    MacroHidAction::MouseClick { input, hold_ms } => {
                        row.raw_set("op", "mouse_click")?;
                        row.raw_set("input", input.as_str())?;
                        if let Some(ms) = hold_ms {
                            row.raw_set("hold_ms", *ms)?;
                        }
                    }
                    MacroHidAction::MouseMoveRel { dx, dy } => {
                        row.raw_set("op", "mouse_move_rel")?;
                        row.raw_set("dx", *dx)?;
                        row.raw_set("dy", *dy)?;
                    }
                    MacroHidAction::MouseWheel { delta_x, delta_y } => {
                        row.raw_set("op", "mouse_wheel")?;
                        row.raw_set("delta_x", *delta_x)?;
                        row.raw_set("delta_y", *delta_y)?;
                    }
                    MacroHidAction::Delay { ms } => {
                        row.raw_set("op", "delay")?;
                        row.raw_set("ms", *ms)?;
                    }
                }
                events.raw_set(index + 1, row)?;
            }
            let table = lua.create_table_with_capacity(0, 5)?;
            table.raw_set("ir_version", ir.ir_version)?;
            table.raw_set("trigger_mode", macro_trigger_mode_str(ir.trigger_mode))?;
            if let Some(interval) = ir.repeat_interval_ms {
                table.raw_set("repeat_interval_ms", interval)?;
            }
            if let Some(count) = ir.repeat_count {
                table.raw_set("repeat_count", count)?;
            }
            table.raw_set("events", events)?;
            Ok(LuaValue::Table(table))
        }
        _ => Err(Error::external(CapabilityError::ConstraintViolation)),
    }
}
