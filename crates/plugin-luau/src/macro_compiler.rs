//! Compile-Once pure-compute Luau sandbox for user `*.macro.luau` scripts
//! (ADR 0016 / `@rigpanel/macro`).
//!
//! Each call creates a brand-new Luau VM with:
//! - Zero HID, filesystem, network, process, OS, `require`, `loadfile`,
//!   `dofile`, `io`, `os`, `package`, `debug`, `coroutine`, or `rigpanel` globals.
//! - Only pure computation stdlib (`bit32`, `math`, `string`, `table`, `utf8`)
//!   and safe base helpers, plus guarded `pcall`/`xpcall` that cannot swallow
//!   deadline interrupts or memory limit errors.
//! - Strict 16 MiB Luau heap limit and strict deadline interrupt.
//! - Bounded input/output byte limits matching `RGP0` worker framing.
//! - Full `MacroProgram::validate()` verification on the emitted IR.

use mlua::{
    ChunkMode, Error, Function, Lua, LuaOptions, MultiValue, StdLib, Table, Value as LuaValue,
    VmState,
};
use rigpanel_plugin_api::{
    CanonicalInputId, CapabilityError, CapabilityId, DEVICE_BUDGET, DeviceCategory,
    DeviceTargetMatcher, ExecutionPreference, LogicalDeviceId, MACRO_IR_VERSION,
    MAX_MACRO_ACTIONS_PER_RULE, MAX_MACRO_MODIFIERS, MAX_MACRO_RULES, MacroAction,
    MacroControlValue, MacroDeviceControlAction, MacroHidAction, MacroLayerAction, MacroProgram,
    MacroRule, MacroTriggerMode, PatchSelector,
};
use std::cell::Cell;
use std::fmt;
use std::rc::Rc;
use std::str::FromStr;
use std::time::{Duration, Instant};

/// Strict Luau heap ceiling enforced for every macro compilation VM (16 MiB).
pub const MACRO_LUAU_MEMORY_LIMIT: usize = 16 * 1024 * 1024;
/// Maximum UTF-8 source length accepted for a single `*.macro.luau` script.
pub const MAX_MACRO_SOURCE_BYTES: usize = 32 * 1024;
/// Maximum serialized JSON byte length permitted for a compiled `MacroProgram`.
pub const MAX_MACRO_OUTPUT_BYTES: usize = 32 * 1024;
/// Maximum wall-clock duration allowed for one compilation transaction.
pub const MAX_MACRO_COMPILE_TIMEOUT: Duration = DEVICE_BUDGET;

const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;
const MAX_KEY_BYTES: usize = 64;
const MAX_ID_BYTES: usize = 128;
const MAX_NAME_BYTES: usize = 256;
const MAX_DESC_BYTES: usize = 1024;
const MAX_INPUT_BYTES: usize = 48;
const MAX_CHOICE_BYTES: usize = 128;
const CHUNK_NAME: &str = "=macro.luau";

/// Typed error returned by [`compile_macro_luau`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MacroCompileError {
    SourceTooLarge,
    OutputTooLarge,
    MemoryLimitExceeded,
    TimedOut,
    Syntax(String),
    Runtime(String),
    InvalidProgram(String),
    Validation(CapabilityError),
}

impl fmt::Display for MacroCompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SourceTooLarge => write!(
                f,
                "macro script exceeded maximum size of {MAX_MACRO_SOURCE_BYTES} bytes"
            ),
            Self::OutputTooLarge => write!(
                f,
                "compiled MacroProgram exceeded maximum size of {MAX_MACRO_OUTPUT_BYTES} bytes"
            ),
            Self::MemoryLimitExceeded => write!(
                f,
                "macro script exceeded Luau heap limit of {MACRO_LUAU_MEMORY_LIMIT} bytes"
            ),
            Self::TimedOut => f.write_str("macro script compilation timed out"),
            Self::Syntax(msg) => write!(f, "macro syntax error: {msg}"),
            Self::Runtime(msg) => write!(f, "macro runtime error: {msg}"),
            Self::InvalidProgram(msg) => write!(f, "invalid MacroProgram specification: {msg}"),
            Self::Validation(err) => write!(f, "MacroProgram validation failed: {err:?}"),
        }
    }
}

impl std::error::Error for MacroCompileError {}

/// Compile a `*.macro.luau` source chunk inside a fresh pure-compute Luau VM
/// and return a fully validated [`MacroProgram`].
pub fn compile_macro_luau(
    source: &str,
    timeout: Duration,
) -> Result<MacroProgram, MacroCompileError> {
    if source.len() > MAX_MACRO_SOURCE_BYTES {
        return Err(MacroCompileError::SourceTooLarge);
    }
    if timeout.is_zero() {
        return Err(MacroCompileError::TimedOut);
    }
    let deadline = Instant::now() + timeout.min(MAX_MACRO_COMPILE_TIMEOUT);
    let timed_out = Rc::new(Cell::new(false));

    let lua = Lua::new_with(
        StdLib::BIT | StdLib::MATH | StdLib::STRING | StdLib::TABLE | StdLib::UTF8,
        LuaOptions::default(),
    )
    .map_err(|err| map_mlua_error(&err, &timed_out, deadline, false))?;
    lua.set_memory_limit(MACRO_LUAU_MEMORY_LIMIT)
        .map_err(|err| map_mlua_error(&err, &timed_out, deadline, false))?;

    let interrupt_flag = Rc::clone(&timed_out);
    lua.set_interrupt(move |_| {
        if Instant::now() >= deadline {
            interrupt_flag.set(true);
            return Err(Error::external(MacroCompileError::TimedOut));
        }
        Ok(VmState::Continue)
    });

    let globals = lua.globals();
    keep_safe_macro_globals(&globals)
        .map_err(|err| map_mlua_error(&err, &timed_out, deadline, false))?;
    install_guarded_pcall(&lua, &globals, Rc::clone(&timed_out), deadline)
        .map_err(|err| map_mlua_error(&err, &timed_out, deadline, false))?;
    let macro_table =
        build_macro_dsl(&lua).map_err(|err| map_mlua_error(&err, &timed_out, deadline, false))?;
    globals
        .raw_set("macro", macro_table)
        .map_err(|err| map_mlua_error(&err, &timed_out, deadline, false))?;

    lua.sandbox(true)
        .map_err(|err| map_mlua_error(&err, &timed_out, deadline, false))?;
    globals.set_readonly(true);
    check_deadline(&timed_out, deadline)?;

    let chunk = lua
        .load(source)
        .set_name(CHUNK_NAME)
        .set_mode(ChunkMode::Text)
        .into_function()
        .map_err(|err| map_mlua_error(&err, &timed_out, deadline, true))?;
    check_deadline(&timed_out, deadline)?;

    let output: LuaValue = chunk
        .call(())
        .map_err(|err| map_mlua_error(&err, &timed_out, deadline, false))?;
    check_deadline(&timed_out, deadline)?;

    let program = parse_macro_program(output)?;
    program.validate().map_err(MacroCompileError::Validation)?;
    let encoded_len = serde_json::to_vec(&program)
        .map_err(|err| MacroCompileError::InvalidProgram(err.to_string()))?
        .len();
    if encoded_len > MAX_MACRO_OUTPUT_BYTES {
        return Err(MacroCompileError::OutputTooLarge);
    }
    check_deadline(&timed_out, deadline)?;
    Ok(program)
}

fn check_deadline(timed_out: &Cell<bool>, deadline: Instant) -> Result<(), MacroCompileError> {
    if timed_out.get() || Instant::now() >= deadline {
        timed_out.set(true);
        Err(MacroCompileError::TimedOut)
    } else {
        Ok(())
    }
}

fn is_uncatchable_error(error: &Error, timed_out: &Cell<bool>, deadline: Instant) -> bool {
    if timed_out.get() || Instant::now() >= deadline {
        timed_out.set(true);
        return true;
    }
    for cause in error.chain() {
        if matches!(cause.downcast_ref::<Error>(), Some(Error::MemoryError(_))) {
            return true;
        }
        if matches!(
            cause.downcast_ref::<MacroCompileError>(),
            Some(MacroCompileError::TimedOut | MacroCompileError::MemoryLimitExceeded)
        ) {
            return true;
        }
    }
    false
}

fn map_mlua_error(
    error: &Error,
    timed_out: &Cell<bool>,
    deadline: Instant,
    is_compile: bool,
) -> MacroCompileError {
    if timed_out.get() || Instant::now() >= deadline {
        timed_out.set(true);
        return MacroCompileError::TimedOut;
    }
    for cause in error.chain() {
        if let Some(compile_err) = cause.downcast_ref::<MacroCompileError>() {
            return compile_err.clone();
        }
        if let Some(&cap_err) = cause.downcast_ref::<CapabilityError>() {
            return MacroCompileError::Validation(cap_err);
        }
        if matches!(cause.downcast_ref::<Error>(), Some(Error::MemoryError(_))) {
            return MacroCompileError::MemoryLimitExceeded;
        }
    }
    let message = sanitize_error_message(error);
    if is_compile {
        MacroCompileError::Syntax(message)
    } else {
        MacroCompileError::Runtime(message)
    }
}

fn sanitize_error_message(error: &Error) -> String {
    let text = error.to_string();
    const MAX_LEN: usize = 240;
    if text.chars().count() <= MAX_LEN {
        text
    } else {
        text.chars().take(MAX_LEN).collect()
    }
}

fn keep_safe_macro_globals(globals: &Table) -> mlua::Result<()> {
    // Explicit pure-compute whitelist. `pcall` and `xpcall` are replaced with
    // deadline/OOM-aware wrappers below; everything else (including `require`,
    // `load`, `loadstring`, `loadfile`, `dofile`, `io`, `os`, `package`,
    // `debug`, `coroutine`, `collectgarbage`, `print`, `buffer`, `rigpanel`)
    // is removed.
    let mut remove = Vec::new();
    globals.for_each(|key: mlua::String, _: LuaValue| {
        let name = key.to_str()?;
        if !matches!(
            name.as_ref(),
            "_G" | "_VERSION"
                | "assert"
                | "error"
                | "ipairs"
                | "next"
                | "pairs"
                | "rawequal"
                | "rawget"
                | "rawlen"
                | "rawset"
                | "select"
                | "tonumber"
                | "tostring"
                | "type"
                | "typeof"
                | "unpack"
                | "bit32"
                | "math"
                | "string"
                | "table"
                | "utf8"
        ) {
            remove.push(key);
        }
        Ok(())
    })?;
    for key in remove {
        globals.raw_set(key, LuaValue::Nil)?;
    }
    Ok(())
}

fn install_guarded_pcall(
    lua: &Lua,
    globals: &Table,
    timed_out: Rc<Cell<bool>>,
    deadline: Instant,
) -> mlua::Result<()> {
    let pcall_flag = Rc::clone(&timed_out);
    let pcall_fn = lua.create_function(move |lua, mut args: MultiValue| {
        if pcall_flag.get() || Instant::now() >= deadline {
            pcall_flag.set(true);
            return Err(Error::external(MacroCompileError::TimedOut));
        }
        let Some(target) = args.pop_front() else {
            return Err(Error::runtime("missing argument #1 to 'pcall'"));
        };
        let LuaValue::Function(func) = target else {
            let mut out = MultiValue::with_capacity(2);
            out.push_back(LuaValue::Boolean(false));
            out.push_back(LuaValue::String(
                lua.create_string("attempt to call a non-function value")?,
            ));
            return Ok(out);
        };
        match func.call::<MultiValue>(args) {
            Ok(results) => {
                let mut out = MultiValue::with_capacity(results.len() + 1);
                out.push_back(LuaValue::Boolean(true));
                out.extend(results);
                Ok(out)
            }
            Err(err) => {
                if is_uncatchable_error(&err, &pcall_flag, deadline) {
                    return Err(err);
                }
                let mut out = MultiValue::with_capacity(2);
                out.push_back(LuaValue::Boolean(false));
                out.push_back(LuaValue::String(
                    lua.create_string(sanitize_error_message(&err))?,
                ));
                Ok(out)
            }
        }
    })?;

    let xpcall_flag = timed_out;
    let xpcall_fn = lua.create_function(move |lua, mut args: MultiValue| {
        if xpcall_flag.get() || Instant::now() >= deadline {
            xpcall_flag.set(true);
            return Err(Error::external(MacroCompileError::TimedOut));
        }
        let Some(target) = args.pop_front() else {
            return Err(Error::runtime("missing argument #1 to 'xpcall'"));
        };
        let Some(LuaValue::Function(handler)) = args.pop_front() else {
            return Err(Error::runtime("argument #2 to 'xpcall' must be a function"));
        };
        let LuaValue::Function(func) = target else {
            let handled = handler
                .call::<LuaValue>(lua.create_string("attempt to call a non-function value")?)?;
            if xpcall_flag.get() || Instant::now() >= deadline {
                xpcall_flag.set(true);
                return Err(Error::external(MacroCompileError::TimedOut));
            }
            let mut out = MultiValue::with_capacity(2);
            out.push_back(LuaValue::Boolean(false));
            out.push_back(handled);
            return Ok(out);
        };
        match func.call::<MultiValue>(args) {
            Ok(results) => {
                let mut out = MultiValue::with_capacity(results.len() + 1);
                out.push_back(LuaValue::Boolean(true));
                out.extend(results);
                Ok(out)
            }
            Err(err) => {
                if is_uncatchable_error(&err, &xpcall_flag, deadline) {
                    return Err(err);
                }
                let handled =
                    handler.call::<LuaValue>(lua.create_string(sanitize_error_message(&err))?)?;
                if xpcall_flag.get() || Instant::now() >= deadline {
                    xpcall_flag.set(true);
                    return Err(Error::external(MacroCompileError::TimedOut));
                }
                let mut out = MultiValue::with_capacity(2);
                out.push_back(LuaValue::Boolean(false));
                out.push_back(handled);
                Ok(out)
            }
        }
    })?;

    globals.raw_set("pcall", pcall_fn)?;
    globals.raw_set("xpcall", xpcall_fn)?;
    Ok(())
}

fn build_macro_dsl(lua: &Lua) -> mlua::Result<Table> {
    let table = lua.create_table_with_capacity(0, 17)?;

    table.raw_set(
        "program",
        lua.create_function(|lua, args: MultiValue| {
            let [spec] = take_args::<1>(args, 1, "macro.program")?;
            let program = parse_macro_program(spec).map_err(Error::external)?;
            program
                .validate()
                .map_err(|err| Error::external(MacroCompileError::Validation(err)))?;
            program_to_lua(lua, &program)
        })?,
    )?;
    table.raw_set(
        "rule",
        lua.create_function(|lua, args: MultiValue| {
            let [spec] = take_args::<1>(args, 1, "macro.rule")?;
            let rule = parse_macro_rule(spec).map_err(Error::external)?;
            rule.validate()
                .map_err(|err| Error::external(MacroCompileError::Validation(err)))?;
            rule_to_lua(lua, &rule)
        })?,
    )?;
    table.raw_set(
        "input",
        lua.create_function(|lua, args: MultiValue| {
            let [id] = take_args::<1>(args, 1, "macro.input")?;
            let input = parse_canonical_input(id).map_err(Error::external)?;
            lua.create_string(input.as_str())
        })?,
    )?;

    table.raw_set(
        "key_down",
        key_action_fn(lua, "macro.key_down", "key_down")?,
    )?;
    table.raw_set("key_up", key_action_fn(lua, "macro.key_up", "key_up")?)?;
    table.raw_set(
        "key_tap",
        lua.create_function(|lua, args: MultiValue| {
            let [input, hold_ms] = take_args::<2>(args, 1, "macro.key_tap")?;
            let input = parse_canonical_input(input).map_err(Error::external)?;
            let hold_ms = parse_opt_int::<u32>(hold_ms, "hold_ms").map_err(Error::external)?;
            let action = MacroHidAction::KeyTap { input, hold_ms };
            action
                .validate()
                .map_err(|err| Error::external(MacroCompileError::Validation(err)))?;
            hid_action_to_lua(lua, &action)
        })?,
    )?;

    table.raw_set(
        "mouse_down",
        mouse_action_fn(lua, "macro.mouse_down", "mouse_down")?,
    )?;
    table.raw_set(
        "mouse_up",
        mouse_action_fn(lua, "macro.mouse_up", "mouse_up")?,
    )?;
    table.raw_set(
        "mouse_click",
        lua.create_function(|lua, args: MultiValue| {
            let [input, hold_ms] = take_args::<2>(args, 1, "macro.mouse_click")?;
            let input = parse_canonical_input(input).map_err(Error::external)?;
            let hold_ms = parse_opt_int::<u32>(hold_ms, "hold_ms").map_err(Error::external)?;
            let action = MacroHidAction::MouseClick { input, hold_ms };
            action
                .validate()
                .map_err(|err| Error::external(MacroCompileError::Validation(err)))?;
            hid_action_to_lua(lua, &action)
        })?,
    )?;
    table.raw_set(
        "mouse_move_rel",
        lua.create_function(|lua, args: MultiValue| {
            let [dx, dy] = take_args::<2>(args, 2, "macro.mouse_move_rel")?;
            let action = MacroHidAction::MouseMoveRel {
                dx: parse_int::<i16>(dx, "dx").map_err(Error::external)?,
                dy: parse_int::<i16>(dy, "dy").map_err(Error::external)?,
            };
            action
                .validate()
                .map_err(|err| Error::external(MacroCompileError::Validation(err)))?;
            hid_action_to_lua(lua, &action)
        })?,
    )?;
    table.raw_set(
        "mouse_wheel",
        lua.create_function(|lua, args: MultiValue| {
            // Parameter order matches docs/proposals/rigpanel-macro-v4.d.luau:
            // mouse_wheel(delta_y, delta_x?)
            let [delta_y, delta_x] = take_args::<2>(args, 1, "macro.mouse_wheel")?;
            let delta_y = parse_int::<i16>(delta_y, "delta_y").map_err(Error::external)?;
            let delta_x = parse_opt_int::<i16>(delta_x, "delta_x")
                .map_err(Error::external)?
                .unwrap_or(0);
            let action = MacroHidAction::MouseWheel { delta_x, delta_y };
            action
                .validate()
                .map_err(|err| Error::external(MacroCompileError::Validation(err)))?;
            hid_action_to_lua(lua, &action)
        })?,
    )?;
    table.raw_set(
        "delay",
        lua.create_function(|lua, args: MultiValue| {
            let [ms] = take_args::<1>(args, 1, "macro.delay")?;
            let action = MacroHidAction::Delay {
                ms: parse_int::<u32>(ms, "ms").map_err(Error::external)?,
            };
            hid_action_to_lua(lua, &action)
        })?,
    )?;

    table.raw_set(
        "layer_momentary",
        layer_action_fn(lua, "macro.layer_momentary", "layer_momentary")?,
    )?;
    table.raw_set(
        "layer_toggle",
        layer_action_fn(lua, "macro.layer_toggle", "layer_toggle")?,
    )?;
    table.raw_set(
        "layer_set",
        layer_action_fn(lua, "macro.layer_set", "layer_set")?,
    )?;

    table.raw_set(
        "device_patch",
        lua.create_function(|lua, args: MultiValue| {
            let [spec] = take_args::<1>(args, 1, "macro.device_patch")?;
            let action = parse_device_patch(spec).map_err(Error::external)?;
            action
                .validate()
                .map_err(|err| Error::external(MacroCompileError::Validation(err)))?;
            device_action_to_lua(lua, &action)
        })?,
    )?;
    table.raw_set(
        "switch_profile",
        lua.create_function(|lua, args: MultiValue| {
            let [profile_id] = take_args::<1>(args, 1, "macro.switch_profile")?;
            let profile_id =
                parse_string(profile_id, MAX_ID_BYTES, "profile_id").map_err(Error::external)?;
            let action = MacroDeviceControlAction::SwitchProfile { profile_id };
            action
                .validate()
                .map_err(|err| Error::external(MacroCompileError::Validation(err)))?;
            device_action_to_lua(lua, &action)
        })?,
    )?;

    table.set_readonly(true);
    Ok(table)
}

fn key_action_fn(lua: &Lua, fn_name: &'static str, op: &'static str) -> mlua::Result<Function> {
    lua.create_function(move |lua, args: MultiValue| {
        let [input] = take_args::<1>(args, 1, fn_name)?;
        let input = parse_canonical_input(input).map_err(Error::external)?;
        let action = match op {
            "key_down" => MacroHidAction::KeyDown { input },
            "key_up" => MacroHidAction::KeyUp { input },
            _ => unreachable!(),
        };
        action
            .validate()
            .map_err(|err| Error::external(MacroCompileError::Validation(err)))?;
        hid_action_to_lua(lua, &action)
    })
}

fn mouse_action_fn(lua: &Lua, fn_name: &'static str, op: &'static str) -> mlua::Result<Function> {
    lua.create_function(move |lua, args: MultiValue| {
        let [input] = take_args::<1>(args, 1, fn_name)?;
        let input = parse_canonical_input(input).map_err(Error::external)?;
        let action = match op {
            "mouse_down" => MacroHidAction::MouseDown { input },
            "mouse_up" => MacroHidAction::MouseUp { input },
            _ => unreachable!(),
        };
        action
            .validate()
            .map_err(|err| Error::external(MacroCompileError::Validation(err)))?;
        hid_action_to_lua(lua, &action)
    })
}

fn layer_action_fn(lua: &Lua, fn_name: &'static str, op: &'static str) -> mlua::Result<Function> {
    lua.create_function(move |lua, args: MultiValue| {
        let [layer] = take_args::<1>(args, 1, fn_name)?;
        let layer = parse_int::<u16>(layer, "layer").map_err(Error::external)?;
        let action = match op {
            "layer_momentary" => MacroLayerAction::LayerMomentary { layer },
            "layer_toggle" => MacroLayerAction::LayerToggle { layer },
            "layer_set" => MacroLayerAction::LayerSet { layer },
            _ => unreachable!(),
        };
        layer_action_to_lua(lua, &action)
    })
}

fn take_args<const MAX: usize>(
    mut args: MultiValue,
    min: usize,
    fn_name: &str,
) -> mlua::Result<[LuaValue; MAX]> {
    if args.len() < min || args.len() > MAX {
        return Err(Error::external(MacroCompileError::InvalidProgram(format!(
            "{fn_name} expects {min}..={MAX} arguments, got {}",
            args.len()
        ))));
    }
    let mut out = [const { LuaValue::Nil }; MAX];
    for slot in &mut out {
        if let Some(value) = args.pop_front() {
            *slot = value;
        }
    }
    Ok(out)
}

fn plain_table(value: LuaValue, ctx: &str) -> Result<Table, MacroCompileError> {
    match value {
        LuaValue::Table(table) if !table.has_metatable() => Ok(table),
        LuaValue::Table(_) => Err(MacroCompileError::InvalidProgram(format!(
            "{ctx} must not have a metatable"
        ))),
        _ => Err(MacroCompileError::InvalidProgram(format!(
            "{ctx} must be a table"
        ))),
    }
}

fn parse_string(value: LuaValue, max_bytes: usize, ctx: &str) -> Result<String, MacroCompileError> {
    let LuaValue::String(text) = value else {
        return Err(MacroCompileError::InvalidProgram(format!(
            "{ctx} must be a string"
        )));
    };
    if text.as_bytes().len() > max_bytes {
        return Err(MacroCompileError::InvalidProgram(format!(
            "{ctx} exceeded maximum length of {max_bytes} bytes"
        )));
    }
    text.to_str()
        .map(|s| s.to_string())
        .map_err(|_| MacroCompileError::InvalidProgram(format!("{ctx} must be valid UTF-8")))
}

fn parse_int<T: TryFrom<i64>>(value: LuaValue, ctx: &str) -> Result<T, MacroCompileError> {
    let number = match value {
        LuaValue::Integer(n) => n as f64,
        LuaValue::Number(n) => n,
        _ => {
            return Err(MacroCompileError::InvalidProgram(format!(
                "{ctx} must be an integer"
            )));
        }
    };
    if !number.is_finite() || number.fract() != 0.0 || number.abs() > MAX_SAFE_INTEGER as f64 {
        return Err(MacroCompileError::InvalidProgram(format!(
            "{ctx} must be a finite safe integer"
        )));
    }
    T::try_from(number as i64)
        .map_err(|_| MacroCompileError::InvalidProgram(format!("{ctx} is out of range")))
}

fn parse_opt_int<T: TryFrom<i64>>(
    value: LuaValue,
    ctx: &str,
) -> Result<Option<T>, MacroCompileError> {
    match value {
        LuaValue::Nil => Ok(None),
        other => parse_int(other, ctx).map(Some),
    }
}

fn parse_array<T>(
    value: LuaValue,
    min: usize,
    max: usize,
    ctx: &str,
    mut read_item: impl FnMut(LuaValue) -> Result<T, MacroCompileError>,
) -> Result<Vec<T>, MacroCompileError> {
    let table = plain_table(value, ctx)?;
    let count = table.raw_len();
    if !(min..=max).contains(&count) {
        return Err(MacroCompileError::InvalidProgram(format!(
            "{ctx} length {count} out of range ({min}..={max})"
        )));
    }
    let mut visited = 0usize;
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (key, _) =
            pair.map_err(|_| MacroCompileError::InvalidProgram(format!("{ctx} traversal failed")))?;
        let index = parse_int::<usize>(key, ctx)?;
        if !(1..=count).contains(&index) {
            return Err(MacroCompileError::InvalidProgram(format!(
                "{ctx} must be a dense 1-based array"
            )));
        }
        visited += 1;
        if visited > count {
            return Err(MacroCompileError::InvalidProgram(format!(
                "{ctx} contains unexpected extra keys"
            )));
        }
    }
    if visited != count {
        return Err(MacroCompileError::InvalidProgram(format!(
            "{ctx} contains holes"
        )));
    }
    let mut out = Vec::with_capacity(count);
    for index in 1..=count {
        let item = table
            .raw_get::<LuaValue>(index)
            .map_err(|_| MacroCompileError::InvalidProgram(format!("{ctx}[{index}] unreadable")))?;
        out.push(read_item(item)?);
    }
    Ok(out)
}

fn parse_canonical_input(value: LuaValue) -> Result<CanonicalInputId, MacroCompileError> {
    let text = parse_string(value, MAX_INPUT_BYTES, "input")?;
    CanonicalInputId::parse(&text).map_err(MacroCompileError::Validation)
}

fn parse_trigger_mode(value: LuaValue) -> Result<MacroTriggerMode, MacroCompileError> {
    match parse_string(value, 32, "trigger_mode")?.as_str() {
        "once_on_press" => Ok(MacroTriggerMode::OnceOnPress),
        "hold_repeat" => Ok(MacroTriggerMode::HoldRepeat),
        "toggle_repeat" => Ok(MacroTriggerMode::ToggleRepeat),
        "toggle_any_key" => Ok(MacroTriggerMode::ToggleAnyKey),
        "repeat_count" => Ok(MacroTriggerMode::RepeatCount),
        "while_held" => Ok(MacroTriggerMode::WhileHeld),
        "on_release" => Ok(MacroTriggerMode::OnRelease),
        _ => Err(MacroCompileError::InvalidProgram(
            "unknown trigger_mode".into(),
        )),
    }
}

fn parse_execution_preference(value: LuaValue) -> Result<ExecutionPreference, MacroCompileError> {
    match parse_string(value, 32, "preference")?.as_str() {
        "onboard_only" => Ok(ExecutionPreference::OnboardOnly),
        "prefer_onboard" => Ok(ExecutionPreference::PreferOnboard),
        "device_control_only" => Ok(ExecutionPreference::DeviceControlOnly),
        "host_fallback_allowed" => Ok(ExecutionPreference::HostFallbackAllowed),
        _ => Err(MacroCompileError::InvalidProgram(
            "unknown preference".into(),
        )),
    }
}

fn parse_device_category(value: LuaValue) -> Result<DeviceCategory, MacroCompileError> {
    match parse_string(value, 32, "target.category")?.as_str() {
        "dac_amp" => Ok(DeviceCategory::DacAmp),
        "audio_box" => Ok(DeviceCategory::AudioBox),
        "mouse" => Ok(DeviceCategory::Mouse),
        "keyboard" => Ok(DeviceCategory::Keyboard),
        _ => Err(MacroCompileError::InvalidProgram(
            "unknown target.category".into(),
        )),
    }
}

fn parse_logical_device_id(value: LuaValue) -> Result<LogicalDeviceId, MacroCompileError> {
    let table = plain_table(value, "target.logical_device_id")?;
    let mut plugin_id = None;
    let mut discriminator = None;
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (k, v) = pair.map_err(|_| {
            MacroCompileError::InvalidProgram("target.logical_device_id unreadable".into())
        })?;
        match parse_string(k, MAX_KEY_BYTES, "target.logical_device_id key")?.as_str() {
            "plugin_id" => plugin_id = Some(parse_string(v, MAX_ID_BYTES, "plugin_id")?),
            "discriminator" => {
                discriminator = Some(parse_string(v, MAX_ID_BYTES, "discriminator")?)
            }
            other => {
                return Err(MacroCompileError::InvalidProgram(format!(
                    "unknown target.logical_device_id field '{other}'"
                )));
            }
        }
    }
    let id = LogicalDeviceId {
        plugin_id: plugin_id.ok_or_else(|| {
            MacroCompileError::InvalidProgram("target.logical_device_id requires plugin_id".into())
        })?,
        discriminator,
    };
    id.validate().map_err(MacroCompileError::Validation)?;
    Ok(id)
}

fn parse_target_matcher(value: LuaValue) -> Result<DeviceTargetMatcher, MacroCompileError> {
    let table = plain_table(value, "target")?;
    let mut logical_device_id = None;
    let mut plugin_id = None;
    let mut category = None;
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (k, v) =
            pair.map_err(|_| MacroCompileError::InvalidProgram("target unreadable".into()))?;
        match parse_string(k, MAX_KEY_BYTES, "target key")?.as_str() {
            "logical_device_id" => logical_device_id = Some(parse_logical_device_id(v)?),
            "plugin_id" => plugin_id = Some(parse_string(v, MAX_ID_BYTES, "target.plugin_id")?),
            "category" => category = Some(parse_device_category(v)?),
            other => {
                return Err(MacroCompileError::InvalidProgram(format!(
                    "unknown target field '{other}'"
                )));
            }
        }
    }
    let target = DeviceTargetMatcher {
        logical_device_id,
        plugin_id,
        category,
    };
    target.validate().map_err(MacroCompileError::Validation)?;
    Ok(target)
}

fn parse_selector(value: LuaValue) -> Result<PatchSelector, MacroCompileError> {
    let table = plain_table(value, "selector")?;
    let mut kind = None;
    let mut index = None;
    let mut input = None;
    let mut profile = None;
    let mut layer = None;
    let mut slot = None;
    let mut keys = Vec::new();
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (k, v) =
            pair.map_err(|_| MacroCompileError::InvalidProgram("selector unreadable".into()))?;
        let key = parse_string(k, MAX_KEY_BYTES, "selector key")?;
        match key.as_str() {
            "kind" => kind = Some(parse_string(v, 32, "selector.kind")?),
            "index" => index = Some(parse_int::<u16>(v, "selector.index")?),
            "input" => input = Some(parse_canonical_input(v)?),
            "profile" => profile = Some(parse_int::<u16>(v, "selector.profile")?),
            "layer" => layer = Some(parse_int::<u16>(v, "selector.layer")?),
            "slot" => slot = Some(parse_int::<u16>(v, "selector.slot")?),
            other => {
                return Err(MacroCompileError::InvalidProgram(format!(
                    "unknown selector field '{other}'"
                )));
            }
        }
        keys.push(key);
    }
    let only_allowed = |allowed: &[&str]| keys.iter().all(|k| allowed.contains(&k.as_str()));
    let selector = match kind.as_deref() {
        Some("profile") if only_allowed(&["kind", "index"]) => PatchSelector::Profile {
            index: index.ok_or_else(|| {
                MacroCompileError::InvalidProgram("profile selector requires index".into())
            })?,
        },
        Some("trigger") if only_allowed(&["kind", "input", "profile", "layer"]) => {
            PatchSelector::Trigger {
                input: input.ok_or_else(|| {
                    MacroCompileError::InvalidProgram("trigger selector requires input".into())
                })?,
                profile,
                layer,
            }
        }
        Some("macro_slot") if only_allowed(&["kind", "slot", "profile"]) => {
            PatchSelector::MacroSlot {
                slot: slot.ok_or_else(|| {
                    MacroCompileError::InvalidProgram("macro_slot selector requires slot".into())
                })?,
                profile,
            }
        }
        Some("band") if only_allowed(&["kind", "index"]) => PatchSelector::Band {
            index: index.ok_or_else(|| {
                MacroCompileError::InvalidProgram("band selector requires index".into())
            })?,
        },
        Some("stage") if only_allowed(&["kind", "index"]) => PatchSelector::Stage {
            index: index.ok_or_else(|| {
                MacroCompileError::InvalidProgram("stage selector requires index".into())
            })?,
        },
        Some("layer") if only_allowed(&["kind", "index"]) => PatchSelector::Layer {
            index: index.ok_or_else(|| {
                MacroCompileError::InvalidProgram("layer selector requires index".into())
            })?,
        },
        _ => {
            return Err(MacroCompileError::InvalidProgram(
                "invalid selector kind or fields".into(),
            ));
        }
    };
    selector.validate().map_err(MacroCompileError::Validation)?;
    Ok(selector)
}

fn parse_control_value(value: LuaValue) -> Result<MacroControlValue, MacroCompileError> {
    match value {
        LuaValue::Boolean(b) => Ok(MacroControlValue::Bool(b)),
        LuaValue::Integer(_) | LuaValue::Number(_) => {
            Ok(MacroControlValue::Integer(parse_int::<i64>(
                value, "value",
            )?))
        }
        LuaValue::String(_) => Ok(MacroControlValue::Choice(parse_string(
            value,
            MAX_CHOICE_BYTES,
            "value",
        )?)),
        LuaValue::Table(_) => {
            let table = plain_table(value, "value")?;
            let mut delta = None;
            let mut count = 0usize;
            for pair in table.pairs::<LuaValue, LuaValue>() {
                let (k, v) =
                    pair.map_err(|_| MacroCompileError::InvalidProgram("value unreadable".into()))?;
                match parse_string(k, MAX_KEY_BYTES, "value key")?.as_str() {
                    "delta" => delta = Some(parse_int::<i64>(v, "value.delta")?),
                    other => {
                        return Err(MacroCompileError::InvalidProgram(format!(
                            "unknown value field '{other}'"
                        )));
                    }
                }
                count += 1;
            }
            if count != 1 {
                return Err(MacroCompileError::InvalidProgram(
                    "delta value must contain only 'delta'".into(),
                ));
            }
            Ok(MacroControlValue::Delta {
                delta: delta.ok_or_else(|| {
                    MacroCompileError::InvalidProgram("delta value missing 'delta'".into())
                })?,
            })
        }
        _ => Err(MacroCompileError::InvalidProgram(
            "value must be boolean, integer, string, or { delta = integer }".into(),
        )),
    }
}

fn parse_device_patch(value: LuaValue) -> Result<MacroDeviceControlAction, MacroCompileError> {
    let table = plain_table(value, "device_patch")?;
    let mut target = None;
    let mut capability = None;
    let mut selector = None;
    let mut patch_value = None;
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (k, v) =
            pair.map_err(|_| MacroCompileError::InvalidProgram("device_patch unreadable".into()))?;
        match parse_string(k, MAX_KEY_BYTES, "device_patch key")?.as_str() {
            "target" => target = Some(parse_target_matcher(v)?),
            "capability" => {
                let cap_str = parse_string(v, MAX_ID_BYTES, "capability")?;
                capability =
                    Some(CapabilityId::from_str(&cap_str).map_err(MacroCompileError::Validation)?);
            }
            "selector" => selector = Some(parse_selector(v)?),
            "value" => patch_value = Some(parse_control_value(v)?),
            other => {
                return Err(MacroCompileError::InvalidProgram(format!(
                    "unknown device_patch field '{other}'"
                )));
            }
        }
    }
    let action = MacroDeviceControlAction::DevicePatch {
        target: target.ok_or_else(|| {
            MacroCompileError::InvalidProgram("device_patch requires target".into())
        })?,
        capability: capability.ok_or_else(|| {
            MacroCompileError::InvalidProgram("device_patch requires capability".into())
        })?,
        selector,
        value: patch_value.ok_or_else(|| {
            MacroCompileError::InvalidProgram("device_patch requires value".into())
        })?,
    };
    action.validate().map_err(MacroCompileError::Validation)?;
    Ok(action)
}

fn parse_macro_action(value: LuaValue) -> Result<MacroAction, MacroCompileError> {
    let table = plain_table(value, "action")?;
    let op = parse_string(
        table
            .raw_get::<LuaValue>("op")
            .map_err(|_| MacroCompileError::InvalidProgram("action.op unreadable".into()))?,
        32,
        "action.op",
    )?;
    let mut keys = Vec::new();
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (k, _) =
            pair.map_err(|_| MacroCompileError::InvalidProgram("action unreadable".into()))?;
        keys.push(parse_string(k, MAX_KEY_BYTES, "action key")?);
    }
    let only_allowed = |allowed: &[&str]| keys.iter().all(|k| allowed.contains(&k.as_str()));
    let get_field = |name: &str| -> Result<LuaValue, MacroCompileError> {
        table
            .raw_get::<LuaValue>(name)
            .map_err(|_| MacroCompileError::InvalidProgram(format!("action.{name} unreadable")))
    };
    let action = match op.as_str() {
        "key_down" if only_allowed(&["op", "input"]) => MacroAction::Hid(MacroHidAction::KeyDown {
            input: parse_canonical_input(get_field("input")?)?,
        }),
        "key_up" if only_allowed(&["op", "input"]) => MacroAction::Hid(MacroHidAction::KeyUp {
            input: parse_canonical_input(get_field("input")?)?,
        }),
        "key_tap" if only_allowed(&["op", "input", "hold_ms"]) => {
            MacroAction::Hid(MacroHidAction::KeyTap {
                input: parse_canonical_input(get_field("input")?)?,
                hold_ms: parse_opt_int::<u32>(get_field("hold_ms")?, "action.hold_ms")?,
            })
        }
        "mouse_down" if only_allowed(&["op", "input"]) => {
            MacroAction::Hid(MacroHidAction::MouseDown {
                input: parse_canonical_input(get_field("input")?)?,
            })
        }
        "mouse_up" if only_allowed(&["op", "input"]) => MacroAction::Hid(MacroHidAction::MouseUp {
            input: parse_canonical_input(get_field("input")?)?,
        }),
        "mouse_click" if only_allowed(&["op", "input", "hold_ms"]) => {
            MacroAction::Hid(MacroHidAction::MouseClick {
                input: parse_canonical_input(get_field("input")?)?,
                hold_ms: parse_opt_int::<u32>(get_field("hold_ms")?, "action.hold_ms")?,
            })
        }
        "mouse_move_rel" if only_allowed(&["op", "dx", "dy"]) => {
            MacroAction::Hid(MacroHidAction::MouseMoveRel {
                dx: parse_int::<i16>(get_field("dx")?, "action.dx")?,
                dy: parse_int::<i16>(get_field("dy")?, "action.dy")?,
            })
        }
        "mouse_wheel" if only_allowed(&["op", "delta_x", "delta_y"]) => {
            MacroAction::Hid(MacroHidAction::MouseWheel {
                delta_x: parse_opt_int::<i16>(get_field("delta_x")?, "action.delta_x")?
                    .unwrap_or(0),
                delta_y: parse_opt_int::<i16>(get_field("delta_y")?, "action.delta_y")?
                    .unwrap_or(0),
            })
        }
        "delay" if only_allowed(&["op", "ms"]) => MacroAction::Hid(MacroHidAction::Delay {
            ms: parse_int::<u32>(get_field("ms")?, "action.ms")?,
        }),
        "layer_momentary" if only_allowed(&["op", "layer"]) => {
            MacroAction::Layer(MacroLayerAction::LayerMomentary {
                layer: parse_int::<u16>(get_field("layer")?, "action.layer")?,
            })
        }
        "layer_toggle" if only_allowed(&["op", "layer"]) => {
            MacroAction::Layer(MacroLayerAction::LayerToggle {
                layer: parse_int::<u16>(get_field("layer")?, "action.layer")?,
            })
        }
        "layer_set" if only_allowed(&["op", "layer"]) => {
            MacroAction::Layer(MacroLayerAction::LayerSet {
                layer: parse_int::<u16>(get_field("layer")?, "action.layer")?,
            })
        }
        "device_patch" if only_allowed(&["op", "target", "capability", "selector", "value"]) => {
            let target = parse_target_matcher(get_field("target")?)?;
            let cap_str = parse_string(get_field("capability")?, MAX_ID_BYTES, "capability")?;
            let capability =
                CapabilityId::from_str(&cap_str).map_err(MacroCompileError::Validation)?;
            let selector = match get_field("selector")? {
                LuaValue::Nil => None,
                other => Some(parse_selector(other)?),
            };
            let value = parse_control_value(get_field("value")?)?;
            MacroAction::DeviceControl(MacroDeviceControlAction::DevicePatch {
                target,
                capability,
                selector,
                value,
            })
        }
        "switch_profile" if only_allowed(&["op", "profile_id"]) => {
            MacroAction::DeviceControl(MacroDeviceControlAction::SwitchProfile {
                profile_id: parse_string(get_field("profile_id")?, MAX_ID_BYTES, "profile_id")?,
            })
        }
        _ => {
            return Err(MacroCompileError::InvalidProgram(format!(
                "invalid action op '{op}' or fields"
            )));
        }
    };
    action.validate().map_err(MacroCompileError::Validation)?;
    Ok(action)
}

fn parse_macro_rule(value: LuaValue) -> Result<MacroRule, MacroCompileError> {
    let table = plain_table(value, "rule")?;
    let mut id = None;
    let mut name = None;
    let mut trigger = None;
    let mut modifiers = Vec::new();
    let mut layer = None;
    let mut trigger_mode = None;
    let mut repeat_interval_ms = None;
    let mut repeat_count = None;
    let mut preference = None;
    let mut actions = None;

    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (k, v) =
            pair.map_err(|_| MacroCompileError::InvalidProgram("rule unreadable".into()))?;
        match parse_string(k, MAX_KEY_BYTES, "rule key")?.as_str() {
            "id" => id = Some(parse_string(v, MAX_ID_BYTES, "rule.id")?),
            "name" => name = Some(parse_string(v, MAX_NAME_BYTES, "rule.name")?),
            "trigger" => trigger = Some(parse_canonical_input(v)?),
            "modifiers" => {
                modifiers = parse_array(
                    v,
                    0,
                    MAX_MACRO_MODIFIERS,
                    "rule.modifiers",
                    parse_canonical_input,
                )?;
            }
            "layer" => layer = Some(parse_int::<u16>(v, "rule.layer")?),
            "trigger_mode" => trigger_mode = Some(parse_trigger_mode(v)?),
            "repeat_interval_ms" => {
                repeat_interval_ms = Some(parse_int::<u32>(v, "rule.repeat_interval_ms")?);
            }
            "repeat_count" => repeat_count = Some(parse_int::<u16>(v, "rule.repeat_count")?),
            "preference" => preference = Some(parse_execution_preference(v)?),
            "actions" => {
                actions = Some(parse_array(
                    v,
                    1,
                    MAX_MACRO_ACTIONS_PER_RULE,
                    "rule.actions",
                    parse_macro_action,
                )?);
            }
            other => {
                return Err(MacroCompileError::InvalidProgram(format!(
                    "unknown rule field '{other}'"
                )));
            }
        }
    }

    Ok(MacroRule {
        id: id.ok_or_else(|| MacroCompileError::InvalidProgram("rule requires id".into()))?,
        name: name.ok_or_else(|| MacroCompileError::InvalidProgram("rule requires name".into()))?,
        trigger: trigger
            .ok_or_else(|| MacroCompileError::InvalidProgram("rule requires trigger".into()))?,
        modifiers,
        layer,
        trigger_mode: trigger_mode.ok_or_else(|| {
            MacroCompileError::InvalidProgram("rule requires trigger_mode".into())
        })?,
        repeat_interval_ms,
        repeat_count,
        preference,
        actions: actions
            .ok_or_else(|| MacroCompileError::InvalidProgram("rule requires actions".into()))?,
    })
}

fn parse_macro_program(value: LuaValue) -> Result<MacroProgram, MacroCompileError> {
    let table = plain_table(value, "program")?;
    let mut ir_version = None;
    let mut name = None;
    let mut description = None;
    let mut rules = None;

    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (k, v) =
            pair.map_err(|_| MacroCompileError::InvalidProgram("program unreadable".into()))?;
        match parse_string(k, MAX_KEY_BYTES, "program key")?.as_str() {
            "ir_version" => ir_version = Some(parse_int::<u16>(v, "program.ir_version")?),
            "name" => name = Some(parse_string(v, MAX_NAME_BYTES, "program.name")?),
            "description" => {
                description = Some(parse_string(v, MAX_DESC_BYTES, "program.description")?);
            }
            "rules" => {
                rules = Some(parse_array(
                    v,
                    1,
                    MAX_MACRO_RULES,
                    "program.rules",
                    parse_macro_rule,
                )?);
            }
            other => {
                return Err(MacroCompileError::InvalidProgram(format!(
                    "unknown program field '{other}'"
                )));
            }
        }
    }

    let ir_version = ir_version
        .ok_or_else(|| MacroCompileError::InvalidProgram("program requires ir_version".into()))?;
    if ir_version != MACRO_IR_VERSION {
        return Err(MacroCompileError::Validation(
            CapabilityError::ConstraintViolation,
        ));
    }

    Ok(MacroProgram {
        ir_version,
        name: name
            .ok_or_else(|| MacroCompileError::InvalidProgram("program requires name".into()))?,
        description,
        rules: rules
            .ok_or_else(|| MacroCompileError::InvalidProgram("program requires rules".into()))?,
    })
}

fn trigger_mode_str(mode: MacroTriggerMode) -> &'static str {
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

fn preference_str(pref: ExecutionPreference) -> &'static str {
    match pref {
        ExecutionPreference::OnboardOnly => "onboard_only",
        ExecutionPreference::PreferOnboard => "prefer_onboard",
        ExecutionPreference::DeviceControlOnly => "device_control_only",
        ExecutionPreference::HostFallbackAllowed => "host_fallback_allowed",
    }
}

fn category_str(cat: DeviceCategory) -> &'static str {
    match cat {
        DeviceCategory::DacAmp => "dac_amp",
        DeviceCategory::AudioBox => "audio_box",
        DeviceCategory::Mouse => "mouse",
        DeviceCategory::Keyboard => "keyboard",
    }
}

fn target_to_lua(lua: &Lua, target: &DeviceTargetMatcher) -> mlua::Result<Table> {
    let table = lua.create_table_with_capacity(0, 3)?;
    if let Some(id) = &target.logical_device_id {
        let id_table = lua.create_table_with_capacity(0, 2)?;
        id_table.raw_set("plugin_id", id.plugin_id.as_str())?;
        if let Some(disc) = &id.discriminator {
            id_table.raw_set("discriminator", disc.as_str())?;
        }
        table.raw_set("logical_device_id", id_table)?;
    }
    if let Some(plugin_id) = &target.plugin_id {
        table.raw_set("plugin_id", plugin_id.as_str())?;
    }
    if let Some(category) = target.category {
        table.raw_set("category", category_str(category))?;
    }
    Ok(table)
}

fn selector_to_lua(lua: &Lua, selector: &PatchSelector) -> mlua::Result<Table> {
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
    Ok(table)
}

fn control_value_to_lua(lua: &Lua, value: &MacroControlValue) -> mlua::Result<LuaValue> {
    match value {
        MacroControlValue::Bool(b) => Ok(LuaValue::Boolean(*b)),
        MacroControlValue::Integer(n) => Ok(LuaValue::Number(*n as f64)),
        MacroControlValue::Choice(s) => Ok(LuaValue::String(lua.create_string(s)?)),
        MacroControlValue::Delta { delta } => {
            let table = lua.create_table_with_capacity(0, 1)?;
            table.raw_set("delta", *delta as f64)?;
            Ok(LuaValue::Table(table))
        }
    }
}

fn hid_action_to_lua(lua: &Lua, action: &MacroHidAction) -> mlua::Result<Table> {
    let table = lua.create_table_with_capacity(0, 3)?;
    match action {
        MacroHidAction::KeyDown { input } => {
            table.raw_set("op", "key_down")?;
            table.raw_set("input", input.as_str())?;
        }
        MacroHidAction::KeyUp { input } => {
            table.raw_set("op", "key_up")?;
            table.raw_set("input", input.as_str())?;
        }
        MacroHidAction::KeyTap { input, hold_ms } => {
            table.raw_set("op", "key_tap")?;
            table.raw_set("input", input.as_str())?;
            if let Some(ms) = hold_ms {
                table.raw_set("hold_ms", *ms)?;
            }
        }
        MacroHidAction::MouseDown { input } => {
            table.raw_set("op", "mouse_down")?;
            table.raw_set("input", input.as_str())?;
        }
        MacroHidAction::MouseUp { input } => {
            table.raw_set("op", "mouse_up")?;
            table.raw_set("input", input.as_str())?;
        }
        MacroHidAction::MouseClick { input, hold_ms } => {
            table.raw_set("op", "mouse_click")?;
            table.raw_set("input", input.as_str())?;
            if let Some(ms) = hold_ms {
                table.raw_set("hold_ms", *ms)?;
            }
        }
        MacroHidAction::MouseMoveRel { dx, dy } => {
            table.raw_set("op", "mouse_move_rel")?;
            table.raw_set("dx", *dx)?;
            table.raw_set("dy", *dy)?;
        }
        MacroHidAction::MouseWheel { delta_x, delta_y } => {
            table.raw_set("op", "mouse_wheel")?;
            table.raw_set("delta_x", *delta_x)?;
            table.raw_set("delta_y", *delta_y)?;
        }
        MacroHidAction::Delay { ms } => {
            table.raw_set("op", "delay")?;
            table.raw_set("ms", *ms)?;
        }
    }
    Ok(table)
}

fn layer_action_to_lua(lua: &Lua, action: &MacroLayerAction) -> mlua::Result<Table> {
    let table = lua.create_table_with_capacity(0, 2)?;
    match action {
        MacroLayerAction::LayerMomentary { layer } => {
            table.raw_set("op", "layer_momentary")?;
            table.raw_set("layer", *layer)?;
        }
        MacroLayerAction::LayerToggle { layer } => {
            table.raw_set("op", "layer_toggle")?;
            table.raw_set("layer", *layer)?;
        }
        MacroLayerAction::LayerSet { layer } => {
            table.raw_set("op", "layer_set")?;
            table.raw_set("layer", *layer)?;
        }
    }
    Ok(table)
}

fn device_action_to_lua(lua: &Lua, action: &MacroDeviceControlAction) -> mlua::Result<Table> {
    let table = lua.create_table_with_capacity(0, 5)?;
    match action {
        MacroDeviceControlAction::DevicePatch {
            target,
            capability,
            selector,
            value,
        } => {
            table.raw_set("op", "device_patch")?;
            table.raw_set("target", target_to_lua(lua, target)?)?;
            table.raw_set("capability", capability.as_str())?;
            if let Some(selector) = selector {
                table.raw_set("selector", selector_to_lua(lua, selector)?)?;
            }
            table.raw_set("value", control_value_to_lua(lua, value)?)?;
        }
        MacroDeviceControlAction::SwitchProfile { profile_id } => {
            table.raw_set("op", "switch_profile")?;
            table.raw_set("profile_id", profile_id.as_str())?;
        }
    }
    Ok(table)
}

fn action_to_lua(lua: &Lua, action: &MacroAction) -> mlua::Result<Table> {
    match action {
        MacroAction::Hid(hid) => hid_action_to_lua(lua, hid),
        MacroAction::Layer(layer) => layer_action_to_lua(lua, layer),
        MacroAction::DeviceControl(dev) => device_action_to_lua(lua, dev),
    }
}

fn rule_to_lua(lua: &Lua, rule: &MacroRule) -> mlua::Result<Table> {
    let table = lua.create_table_with_capacity(0, 10)?;
    table.raw_set("id", rule.id.as_str())?;
    table.raw_set("name", rule.name.as_str())?;
    table.raw_set("trigger", rule.trigger.as_str())?;
    if !rule.modifiers.is_empty() {
        let mods = lua.create_table_with_capacity(rule.modifiers.len(), 0)?;
        for (idx, modifier) in rule.modifiers.iter().enumerate() {
            mods.raw_set(idx + 1, modifier.as_str())?;
        }
        table.raw_set("modifiers", mods)?;
    }
    if let Some(layer) = rule.layer {
        table.raw_set("layer", layer)?;
    }
    table.raw_set("trigger_mode", trigger_mode_str(rule.trigger_mode))?;
    if let Some(interval) = rule.repeat_interval_ms {
        table.raw_set("repeat_interval_ms", interval)?;
    }
    if let Some(count) = rule.repeat_count {
        table.raw_set("repeat_count", count)?;
    }
    if let Some(preference) = rule.preference {
        table.raw_set("preference", preference_str(preference))?;
    }
    let actions = lua.create_table_with_capacity(rule.actions.len(), 0)?;
    for (idx, action) in rule.actions.iter().enumerate() {
        actions.raw_set(idx + 1, action_to_lua(lua, action)?)?;
    }
    table.raw_set("actions", actions)?;
    Ok(table)
}

fn program_to_lua(lua: &Lua, program: &MacroProgram) -> mlua::Result<Table> {
    let table = lua.create_table_with_capacity(0, 4)?;
    table.raw_set("ir_version", program.ir_version)?;
    table.raw_set("name", program.name.as_str())?;
    if let Some(description) = &program.description {
        table.raw_set("description", description.as_str())?;
    }
    let rules = lua.create_table_with_capacity(program.rules.len(), 0)?;
    for (idx, rule) in program.rules.iter().enumerate() {
        rules.raw_set(idx + 1, rule_to_lua(lua, rule)?)?;
    }
    table.raw_set("rules", rules)?;
    Ok(table)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAST_TIMEOUT: Duration = Duration::from_secs(2);

    #[test]
    fn luau_script_matches_visual_macro_ir_exactly() {
        let visual = MacroProgram {
            ir_version: MACRO_IR_VERSION,
            name: "Desktop Workflow".into(),
            description: Some("Visual vs Luau IR equivalence".into()),
            rules: vec![
                MacroRule {
                    id: "aux_mute_dac".into(),
                    name: "Mute DAC".into(),
                    trigger: CanonicalInputId::parse("mouse_aux:1").unwrap(),
                    modifiers: vec![CanonicalInputId::parse("LeftCtrl").unwrap()],
                    layer: Some(1),
                    trigger_mode: MacroTriggerMode::OnceOnPress,
                    repeat_interval_ms: None,
                    repeat_count: None,
                    preference: Some(ExecutionPreference::DeviceControlOnly),
                    actions: vec![
                        MacroAction::DeviceControl(MacroDeviceControlAction::DevicePatch {
                            target: DeviceTargetMatcher {
                                logical_device_id: Some(LogicalDeviceId::with_discriminator(
                                    "example.dac",
                                    "slot-a",
                                )),
                                plugin_id: None,
                                category: Some(DeviceCategory::DacAmp),
                            },
                            capability: CapabilityId::AudioDeviceMute,
                            selector: Some(PatchSelector::Profile { index: 0 }),
                            value: MacroControlValue::Choice("toggle".into()),
                        }),
                        MacroAction::DeviceControl(MacroDeviceControlAction::SwitchProfile {
                            profile_id: "gaming".into(),
                        }),
                    ],
                },
                MacroRule {
                    id: "quick_copy_and_scroll".into(),
                    name: "Copy & Scroll".into(),
                    trigger: CanonicalInputId::parse("mouse_forward").unwrap(),
                    modifiers: Vec::new(),
                    layer: None,
                    trigger_mode: MacroTriggerMode::HoldRepeat,
                    repeat_interval_ms: Some(120),
                    repeat_count: None,
                    preference: Some(ExecutionPreference::PreferOnboard),
                    actions: vec![
                        MacroAction::Hid(MacroHidAction::KeyDown {
                            input: CanonicalInputId::parse("LeftCtrl").unwrap(),
                        }),
                        MacroAction::Hid(MacroHidAction::KeyTap {
                            input: CanonicalInputId::parse("KeyC").unwrap(),
                            hold_ms: Some(10),
                        }),
                        MacroAction::Hid(MacroHidAction::Delay { ms: 15 }),
                        MacroAction::Hid(MacroHidAction::KeyUp {
                            input: CanonicalInputId::parse("LeftCtrl").unwrap(),
                        }),
                        MacroAction::Hid(MacroHidAction::MouseDown {
                            input: CanonicalInputId::parse("mouse_left").unwrap(),
                        }),
                        MacroAction::Hid(MacroHidAction::MouseMoveRel { dx: 4, dy: -2 }),
                        MacroAction::Hid(MacroHidAction::MouseWheel {
                            delta_x: 1,
                            delta_y: -3,
                        }),
                        MacroAction::Hid(MacroHidAction::MouseUp {
                            input: CanonicalInputId::parse("mouse_left").unwrap(),
                        }),
                        MacroAction::Hid(MacroHidAction::MouseClick {
                            input: CanonicalInputId::parse("mouse_right").unwrap(),
                            hold_ms: Some(5),
                        }),
                        MacroAction::Layer(MacroLayerAction::LayerMomentary { layer: 2 }),
                        MacroAction::Layer(MacroLayerAction::LayerToggle { layer: 3 }),
                        MacroAction::Layer(MacroLayerAction::LayerSet { layer: 0 }),
                    ],
                },
            ],
        };
        visual.validate().unwrap();

        let script = r##"
            local prefix = string.lower("MOUSE")
            local aux_id = macro.input(prefix .. "_aux:" .. tostring(bit32.band(1, 0xff)))
            local copy_key = "Key" .. string.upper("c")
            local ok_caught, err_msg = pcall(function() error("expected") end)
            assert(ok_caught == false and type(err_msg) == "string")
            local xok, xmsg = xpcall(function() error("boom") end, function(e) return "wrapped:" .. e end)
            assert(xok == false and string.find(xmsg, "wrapped:", 1, true) == 1)
            local items = { 1, 2 }
            local a, b = table.unpack(items)
            assert(a + b == math.floor(3.9) and utf8.len("宏") == 1)
            assert(select("#", 10, 20) == 2 and type(next(items)) == "number")
            assert(tonumber("120") == 120)
            local iter_sum = 0
            for _, v in ipairs(items) do iter_sum = iter_sum + v end
            for _, v in pairs(items) do iter_sum = iter_sum + v end
            assert(iter_sum == 6)

            return macro.program({
                ir_version = 1,
                name = "Desktop Workflow",
                description = "Visual vs Luau IR equivalence",
                rules = {
                    macro.rule({
                        id = "aux_mute_dac",
                        name = "Mute DAC",
                        trigger = aux_id,
                        modifiers = { macro.input("LeftCtrl") },
                        layer = 1,
                        trigger_mode = "once_on_press",
                        preference = "device_control_only",
                        actions = {
                            macro.device_patch({
                                target = {
                                    logical_device_id = { plugin_id = "example.dac", discriminator = "slot-a" },
                                    category = "dac_amp",
                                },
                                capability = "audio.device.mute",
                                selector = { kind = "profile", index = 0 },
                                value = "toggle",
                            }),
                            macro.switch_profile("gaming"),
                        },
                    }),
                    macro.rule({
                        id = "quick_copy_and_scroll",
                        name = "Copy & Scroll",
                        trigger = macro.input("mouse_forward"),
                        trigger_mode = "hold_repeat",
                        repeat_interval_ms = 120,
                        preference = "prefer_onboard",
                        actions = {
                            macro.key_down("LeftCtrl"),
                            macro.key_tap(copy_key, 10),
                            macro.delay(15),
                            macro.key_up("LeftCtrl"),
                            macro.mouse_down("mouse_left"),
                            macro.mouse_move_rel(4, -2),
                            macro.mouse_wheel(-3, 1),
                            macro.mouse_up("mouse_left"),
                            macro.mouse_click("mouse_right", 5),
                            macro.layer_momentary(2),
                            macro.layer_toggle(3),
                            macro.layer_set(0),
                        },
                    }),
                },
            })
        "##;

        let compiled = compile_macro_luau(script, FAST_TIMEOUT).expect("valid script compiles");
        assert_eq!(compiled, visual);
    }

    #[test]
    fn rejects_vk_codes_and_invalid_canonical_inputs() {
        for bad in ["VK_SPACE", "vk_a", "0x41", "not_a_key", ""] {
            let script = format!(
                r#"return macro.program({{
                    ir_version = 1,
                    name = "Bad",
                    rules = {{
                        macro.rule({{
                            id = "r1",
                            name = "Bad Key",
                            trigger = "mouse_back",
                            trigger_mode = "once_on_press",
                            actions = {{ macro.key_tap("{bad}") }},
                        }})
                    }},
                }})"#
            );
            assert!(
                matches!(
                    compile_macro_luau(&script, FAST_TIMEOUT),
                    Err(MacroCompileError::Validation(
                        CapabilityError::ConstraintViolation
                    ))
                ),
                "expected rejection for input {bad:?}"
            );
        }
    }

    #[test]
    fn rejects_unpaired_key_down_and_mouse_down() {
        let unpaired_key = r#"
            return macro.program({
                ir_version = 1,
                name = "Unpaired",
                rules = {
                    macro.rule({
                        id = "r1",
                        name = "Stuck key",
                        trigger = "mouse_back",
                        trigger_mode = "once_on_press",
                        actions = { macro.key_down("LeftCtrl"), macro.key_tap("KeyC") },
                    })
                },
            })
        "#;
        assert_eq!(
            compile_macro_luau(unpaired_key, FAST_TIMEOUT),
            Err(MacroCompileError::Validation(
                CapabilityError::ConstraintViolation
            ))
        );

        let unpaired_mouse = r#"
            return macro.program({
                ir_version = 1,
                name = "Unpaired Mouse",
                rules = {
                    macro.rule({
                        id = "r1",
                        name = "Stuck button",
                        trigger = "mouse_back",
                        trigger_mode = "once_on_press",
                        actions = { macro.mouse_down("mouse_left") },
                    })
                },
            })
        "#;
        assert_eq!(
            compile_macro_luau(unpaired_mouse, FAST_TIMEOUT),
            Err(MacroCompileError::Validation(
                CapabilityError::ConstraintViolation
            ))
        );
    }

    #[test]
    fn rejects_zero_delay_repeating_loop() {
        for mode in ["hold_repeat", "toggle_repeat", "toggle_any_key"] {
            let script = format!(
                r#"return macro.program({{
                    ir_version = 1,
                    name = "Zero Delay",
                    rules = {{
                        macro.rule({{
                            id = "r1",
                            name = "Spin",
                            trigger = "mouse_back",
                            trigger_mode = "{mode}",
                            actions = {{ macro.key_tap("KeyA") }},
                        }})
                    }},
                }})"#
            );
            assert_eq!(
                compile_macro_luau(&script, FAST_TIMEOUT),
                Err(MacroCompileError::Validation(
                    CapabilityError::ConstraintViolation
                )),
                "mode {mode} without delay must be rejected"
            );
        }
    }

    #[test]
    fn blocks_all_side_effect_globals() {
        for global in [
            "os",
            "io",
            "require",
            "loadfile",
            "dofile",
            "load",
            "loadstring",
            "package",
            "debug",
            "coroutine",
            "collectgarbage",
            "print",
            "rigpanel",
            "buffer",
            "getfenv",
            "setfenv",
            "getmetatable",
            "setmetatable",
        ] {
            let script = format!(
                r#"assert({global} == nil, "{global} leaked"); return macro.program({{
                    ir_version = 1,
                    name = "Probe",
                    rules = {{
                        macro.rule({{
                            id = "r1",
                            name = "Ok",
                            trigger = "mouse_back",
                            trigger_mode = "once_on_press",
                            actions = {{ macro.key_tap("KeyA") }},
                        }})
                    }},
                }})"#
            );
            assert!(
                compile_macro_luau(&script, FAST_TIMEOUT).is_ok(),
                "{global} must be nil"
            );
        }

        let call_os = r#"return os.execute("echo nope")"#;
        assert!(matches!(
            compile_macro_luau(call_os, FAST_TIMEOUT),
            Err(MacroCompileError::Runtime(_))
        ));
    }

    #[test]
    fn rejects_post_constructor_mutation_and_metatables() {
        let mutated = r#"
            local p = macro.program({
                ir_version = 1,
                name = "Mutated",
                rules = {
                    macro.rule({
                        id = "r1",
                        name = "Ok",
                        trigger = "mouse_back",
                        trigger_mode = "once_on_press",
                        actions = { macro.key_tap("KeyA") },
                    })
                },
            })
            p.rules[1].actions[1].input = "VK_A"
            return p
        "#;
        assert_eq!(
            compile_macro_luau(mutated, FAST_TIMEOUT),
            Err(MacroCompileError::Validation(
                CapabilityError::ConstraintViolation
            ))
        );
    }

    #[test]
    fn rejects_readonly_macro_table_mutation_and_bytecode() {
        let tamper = r#"macro.key_down = function() return {} end; return {}"#;
        assert!(matches!(
            compile_macro_luau(tamper, FAST_TIMEOUT),
            Err(MacroCompileError::Runtime(_))
        ));

        let bytecode = mlua::Compiler::new().compile("return {}").unwrap();
        let as_str = String::from_utf8_lossy(&bytecode);
        assert!(matches!(
            compile_macro_luau(&as_str, FAST_TIMEOUT),
            Err(MacroCompileError::Syntax(_))
        ));
    }

    #[test]
    fn rejects_oversized_source_and_oversized_output() {
        let big_source = " ".repeat(MAX_MACRO_SOURCE_BYTES + 1);
        assert_eq!(
            compile_macro_luau(&big_source, FAST_TIMEOUT),
            Err(MacroCompileError::SourceTooLarge)
        );

        let big_output = r#"
            local actions = {}
            for i = 1, 256 do
                actions[i] = macro.key_tap("KeyA", 1)
            end
            local rules = {}
            for r = 1, 10 do
                rules[r] = macro.rule({
                    id = "rule_" .. tostring(r),
                    name = "Rule " .. tostring(r),
                    trigger = "mouse_back",
                    trigger_mode = "once_on_press",
                    actions = actions,
                })
            end
            return macro.program({
                ir_version = 1,
                name = "Huge Program",
                rules = rules,
            })
        "#;
        assert_eq!(
            compile_macro_luau(big_output, FAST_TIMEOUT),
            Err(MacroCompileError::OutputTooLarge)
        );
    }

    #[test]
    fn stops_infinite_loop_and_pcall_wrapped_loop_on_deadline() {
        let start = Instant::now();
        assert_eq!(
            compile_macro_luau("while true do end", Duration::from_millis(100)),
            Err(MacroCompileError::TimedOut)
        );
        assert!(start.elapsed() < Duration::from_secs(2));

        let start = Instant::now();
        assert_eq!(
            compile_macro_luau(
                "while true do pcall(function() while true do end end) end",
                Duration::from_millis(100),
            ),
            Err(MacroCompileError::TimedOut)
        );
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn enforces_16mib_heap_limit() {
        let oom = r#"
            local t = {}
            local chunk = string.rep("A", 1024 * 1024)
            for i = 1, 32 do
                t[i] = chunk .. tostring(i)
            end
            return {}
        "#;
        assert_eq!(
            compile_macro_luau(oom, FAST_TIMEOUT),
            Err(MacroCompileError::MemoryLimitExceeded)
        );
    }

    #[test]
    fn supports_device_patch_delta_and_repeat_count_and_fresh_vm() {
        let script = r#"
            local leaked = rawget(_G, "MACRO_LEAK")
            assert(leaked == nil)
            return macro.program({
                ir_version = 1,
                name = "Delta",
                rules = {
                    macro.rule({
                        id = "vol_step",
                        name = "Volume Up",
                        trigger = "encoder_cw:0",
                        trigger_mode = "repeat_count",
                        repeat_count = 3,
                        preference = "device_control_only",
                        actions = {
                            macro.device_patch({
                                target = { plugin_id = "example.dac" },
                                capability = "audio.device.volume",
                                value = { delta = 2 },
                            })
                        },
                    })
                },
            })
        "#;
        let p1 = compile_macro_luau(script, FAST_TIMEOUT).unwrap();
        let p2 = compile_macro_luau(script, FAST_TIMEOUT).unwrap();
        assert_eq!(p1, p2);
    }
}
