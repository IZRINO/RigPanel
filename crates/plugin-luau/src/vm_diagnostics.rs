use crate::diagnostics::{
    DiagnosticCollector, SourceLocation, StackFrame, TEXT_BYTES, VmError, bounded_text,
};
use mlua::{
    Error, ErrorContext, FromLuaMulti, Function, IntoLuaMulti, Lua, MultiValue, Value as LuaValue,
    ffi,
};
use rigpanel_plugin_api::CapabilityError;
use std::{borrow::Cow, cell::Cell, rc::Rc, time::Instant};

const STACK_FRAMES: usize = 6;
const STACK_SCAN_LIMIT: usize = 40;
const FUNCTION_NAME_BYTES: usize = 64;
const RECORDED: &str = "RigPanel has recorded this VM error";
const SCRIPT_SIGNAL: &str = "Luau raised a RigPanel error";

pub(crate) fn script_signal(error: CapabilityError) -> Error {
    Error::external(error).context(SCRIPT_SIGNAL)
}

pub(crate) struct VmDiagnostics {
    on_error: Function,
    collector: DiagnosticCollector,
    source: SourceLayout,
    deadline: Instant,
    handled: Rc<Cell<bool>>,
}

#[derive(Clone, Copy)]
struct SourceLayout {
    file: &'static str,
    offset: u32,
}

impl SourceLayout {
    fn location(self, line: u32) -> Option<SourceLocation> {
        let file_line = line.checked_add(self.offset)?;
        (line != 0).then(|| SourceLocation {
            file: self.file.into(),
            line: file_line,
        })
    }

    /// Only the compiler's SyntaxError message has a trusted prefix. For an
    /// arbitrary runtime error string, consult the live stack for locations.
    fn split_prefix(self, message: &str) -> Option<(u32, &str)> {
        let rest = message.strip_prefix(self.file)?.strip_prefix(':')?;
        let (line, text) = rest.split_once(": ")?;
        let line = line.parse().ok()?;
        Some((line, text))
    }
}

impl VmDiagnostics {
    pub(crate) fn new(
        lua: &Lua,
        collector: DiagnosticCollector,
        (file, offset): (&'static str, u32),
        deadline: Instant,
    ) -> mlua::Result<Self> {
        let source = SourceLayout { file, offset };
        let errors = collector.clone();
        let handled = Rc::new(Cell::new(false));
        let handler_state = handled.clone();
        let on_error = lua.create_function(move |lua, value: LuaValue| {
            handler_state.set(true);
            if Instant::now() < deadline && !already_recorded(&value) {
                match &value {
                    LuaValue::Error(error) if let Some(message) = runtime_message(error) => {
                        record(&errors, source, lua, message.as_bytes());
                    }
                    LuaValue::Error(_) => {}
                    LuaValue::String(text) => record(&errors, source, lua, &text.as_bytes()),
                    _ => record(&errors, source, lua, b"Luau raised a non-string error"),
                }
            }
            // mlua's wrapped Rust errors still have to traverse the original
            // typed error chain, particularly for timeouts and memory errors.
            Ok(value)
        })?;
        Ok(Self {
            on_error,
            collector,
            source,
            deadline,
            handled,
        })
    }

    pub(crate) fn compile_error(&self, error: &Error) {
        let message = match error {
            Error::SyntaxError { message, .. } | Error::MemoryError(message) => message,
            _ => return,
        };
        if !self.collector.wants_error() {
            return;
        }
        let (location, message) = if matches!(error, Error::SyntaxError { .. })
            && let Some((line, message)) = self.source.split_prefix(message)
        {
            (self.source.location(line), message)
        } else {
            (None, message.as_str())
        };
        let (message, truncated) = bounded_text(message.as_bytes(), TEXT_BYTES);
        self.collector.error(
            VmError {
                message,
                location,
                stack: Vec::new(),
            },
            truncated,
        );
    }

    fn call<R: VmReturn>(
        &self,
        lua: &Lua,
        function: &Function,
        args: impl IntoLuaMulti,
    ) -> mlua::Result<R> {
        let mut args = lua.pack_multi(args)?;
        let argc = i32::try_from(args.len()).map_err(|_| Error::StackError)?;
        args.push_front(LuaValue::Function(function.clone()));
        args.push_front(LuaValue::Function(self.on_error.clone()));
        let mut status = ffi::LUA_OK;
        self.handled.set(false);
        // SAFETY: exec_raw locks the state and guards its stack. Its closure
        // receives only the arguments we put there (handler, target, args).
        // The inner pcall contains VM exceptions and invokes the host-owned
        // handler while the target's stack can still be inspected. After it
        // returns, the handler is removed, leaving results or one error.
        let values = unsafe {
            lua.exec_raw::<MultiValue>(args, |state| {
                status = ffi::lua_pcall(state, argc, R::COUNT, 1);
                ffi::lua_remove(state, 1);
            })
        };
        let mut values = values.inspect_err(|error| {
            if !self.handled.get() {
                self.compile_error(error);
            }
        })?;
        match status {
            ffi::LUA_OK => lua.unpack_multi(values),
            ffi::LUA_ERRMEM => {
                let error = Error::MemoryError("not enough memory".into());
                if !self.handled.get() && Instant::now() < self.deadline {
                    self.compile_error(&error);
                }
                Err(error.context(RECORDED))
            }
            _ => {
                let cause = match values.pop_front() {
                    Some(LuaValue::Error(error)) => *error,
                    // The raw VM message and its frames have already been
                    // taken within the handler. Avoid copying a giant Lua
                    // string just to map it to the caller's typed fallback.
                    _ => Error::runtime("Luau runtime error"),
                };
                Err(cause.context(RECORDED))
            }
        }
    }
}

pub(crate) fn call<R: VmReturn>(
    lua: &Lua,
    diagnostics: Option<&VmDiagnostics>,
    function: &Function,
    args: impl IntoLuaMulti,
) -> mlua::Result<R> {
    if let Some(diagnostics) = diagnostics {
        diagnostics.call(lua, function, args)
    } else {
        function.call(args)
    }
}

/// Ask the protected VM call to retain only the results the adapter uses.
pub(crate) trait VmReturn: FromLuaMulti {
    const COUNT: i32;
}

impl VmReturn for () {
    const COUNT: i32 = 0;
}

impl VmReturn for LuaValue {
    const COUNT: i32 = 1;
}

impl VmReturn for (LuaValue, LuaValue) {
    const COUNT: i32 = 2;
}

fn already_recorded(value: &LuaValue) -> bool {
    let LuaValue::Error(error) = value else {
        return false;
    };
    error.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<Error>(),
            Some(Error::WithContext { context, .. }) if context == RECORDED
        )
    })
}

fn runtime_message(error: &Error) -> Option<Cow<'_, str>> {
    let mut script_signal = false;
    for cause in error.chain() {
        match cause.downcast_ref::<Error>() {
            Some(Error::RuntimeError(message) | Error::MemoryError(message)) => {
                return Some(Cow::Borrowed(message));
            }
            Some(Error::CallbackDestructed) => return Some("callback has expired".into()),
            Some(Error::StackError) => return Some("Luau stack limit reached".into()),
            Some(Error::WithContext { context, .. }) if context == SCRIPT_SIGNAL => {
                script_signal = true;
            }
            _ => {}
        }
        if let Some(error) = cause.downcast_ref::<CapabilityError>() {
            return script_signal.then(|| Cow::Owned(error.to_string()));
        }
    }
    Some("Luau callback error".into())
}

fn record(collector: &DiagnosticCollector, source: SourceLayout, lua: &Lua, message: &[u8]) {
    if !collector.wants_error() {
        return;
    }
    let mut stack = Vec::with_capacity(STACK_FRAMES);
    let mut truncated = true;
    let mut shortened_function = false;
    for level in 0..STACK_SCAN_LIMIT {
        let Some(frame) = lua.inspect_stack(level, |debug| {
            let name = debug.source().source?;
            if name.strip_prefix('=') != Some(source.file) {
                return None;
            }
            let line = u32::try_from(debug.current_line()?).ok()?;
            let location = source.location(line)?;
            let function = debug.names().name.map(|name| {
                let (text, short) = bounded_text(name.as_bytes(), FUNCTION_NAME_BYTES);
                shortened_function |= short;
                text
            });
            Some(StackFrame { location, function })
        }) else {
            truncated = false;
            break;
        };
        if let Some(frame) = frame {
            if stack.len() == STACK_FRAMES {
                break;
            }
            stack.push(frame);
        }
    }
    let location = stack.first().map(|frame| frame.location.clone());
    // Strip the VM's ordinary prefix only when it agrees with a real
    // frame. Do not scan arbitrary script text for frames or positions.
    let prefix = location.as_ref().map(|location| {
        let raw_line = location.line - source.offset;
        format!("{}:{raw_line}: ", source.file)
    });
    let message = prefix
        .as_deref()
        .and_then(|prefix| message.strip_prefix(prefix.as_bytes()))
        .unwrap_or(message);
    let (message, short) = bounded_text(message, TEXT_BYTES);
    collector.error(
        VmError {
            message,
            location,
            stack,
        },
        truncated || shortened_function || short,
    );
}
