//! Runs one V8 isolate and drives it over stdin and stdout: codemode runtime
//! protocol v1.
//!
//!     codemode-host
//!
//! Each input line is one request. The first must be `init`, and it comes once:
//!
//!     {"init": {"prelude": "<js source>", "timeout_ms": 1000, "memory_mb": 64}}
//!     {"call": {"method": "start", "arg": <json>}}
//!
//! `call` invokes that prelude method with `arg` as JSON text, runs the
//! microtask queue, and returns what the prelude's flush() returned. Each
//! request gets one line back:
//!
//!     {"ok": <json>}          init: {"protocol": 1, "engine": "..."}
//!                             call: flush()'s string, parsed as JSON
//!     {"error": "<text>"}     the method threw; the isolate is still usable
//!     {"trap": "<text>"}      the isolate is dead; the host exits with status 1.
//!                             "timeout", "out of memory", or "prelude failed: ..."
//!
//! A prelude that fails to load is a trap. When stdin closes the host exits
//! with status 0, stopping a request that is still running.
//!
//! One process is one isolate. Pea starts a process per script run.
//!
//! V8 vocabulary used below:
//!   Isolate      one V8 heap and the thread running JS on it
//!   Context      a global object and its built-ins, inside an isolate
//!   HandleScope  owns the Local handles made inside it; they die with it
//!   Local        a handle to a JS value, valid while its scope lives
//!   Global       a handle that outlives scopes, until it's dropped
//!   TryCatch     a scope that catches the exception a JS call throws
//!   terminate    IsolateHandle::terminate_execution, callable from any thread.
//!                It unwinds running JS with an exception JS can't catch.

use std::io::{BufRead, Write};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

/// Codemode runtime protocol version spoken by this host.
const PROTOCOL: u64 = 1;

/// The resource name of the prelude, as V8 prints it in stack frames.
const PRELUDE_NAME: &str = "prelude.js";

/// Runs before the prelude. Deletes every global outside ECMAScript and ECMA-402:
/// `console`, `WebAssembly`, and anything a later V8 adds.
const STRIP_GLOBALS: &str = r#"
(() => {
  const keep = new Set([
    "globalThis", "Infinity", "NaN", "undefined",
    "eval", "isFinite", "isNaN", "parseFloat", "parseInt",
    "decodeURI", "decodeURIComponent", "encodeURI", "encodeURIComponent",
    "escape", "unescape",
    "AggregateError", "Array", "ArrayBuffer", "AsyncDisposableStack", "Atomics",
    "BigInt", "BigInt64Array", "BigUint64Array", "Boolean", "DataView", "Date",
    "DisposableStack", "Error", "EvalError", "FinalizationRegistry",
    "Float16Array", "Float32Array", "Float64Array", "Function",
    "Int8Array", "Int16Array", "Int32Array", "Intl", "Iterator", "JSON",
    "Map", "Math", "Number", "Object", "Promise", "Proxy",
    "RangeError", "ReferenceError", "Reflect", "RegExp", "Set",
    "SharedArrayBuffer", "String", "SuppressedError", "Symbol", "SyntaxError",
    "Temporal", "TypeError", "URIError",
    "Uint8Array", "Uint8ClampedArray", "Uint16Array", "Uint32Array",
    "WeakMap", "WeakRef", "WeakSet",
  ]);
  for (const name of Reflect.ownKeys(globalThis)) {
    if (typeof name === "string" && !keep.has(name) && !delete globalThis[name]) {
      throw new Error("can't remove the global " + name);
    }
  }
})()
"#;

// The isolate's thread-safe handle, for the watchdog and the stdin reader.
static HANDLE: OnceLock<v8::IsolateHandle> = OnceLock::new();
// Why execution was terminated. Set before calling terminate.
static TIMED_OUT: AtomicBool = AtomicBool::new(false);
static OUT_OF_MEMORY: AtomicBool = AtomicBool::new(false);
static STDIN_CLOSED: AtomicBool = AtomicBool::new(false);

/// One line from stdin, or its end.
enum Input {
    Line(String),
    Closed,
}

/// The limits and prelude from a valid `init`.
struct Init {
    prelude: String,
    timeout: Duration,
    memory_mb: usize,
}

/// What running one piece of JS came to.
enum Outcome {
    Ok(String),    // init: empty; call: flush()'s string
    Error(String), // the JS threw: error text with its stack
    Terminated,    // terminate stopped it; the flags say why
}

/// Writes one JSON line to stdout and flushes, so a reader sees it immediately.
fn emit(line: Value) {
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{line}").ok(); // Value's Display is compact JSON, no newlines
    stdout.flush().ok();
}

/// Reports a trap and ends the process.
fn trap(text: &str) -> ! {
    emit(json!({ "trap": text }));
    std::process::exit(1);
}

/// Ends the process after a terminate: status 0 for closed stdin, a trap otherwise.
fn terminated() -> ! {
    if STDIN_CLOSED.load(Ordering::SeqCst) {
        std::process::exit(0);
    } else if OUT_OF_MEMORY.load(Ordering::SeqCst) {
        trap("out of memory");
    } else if TIMED_OUT.load(Ordering::SeqCst) {
        trap("timeout");
    } else {
        trap("terminated");
    }
}

/// "V8 14.x.y.z".
fn engine() -> String {
    format!("V8 {}", v8::V8::get_version())
}

/// flush() returns JSON text: embed it as JSON, or as a string if it isn't valid.
fn ok_value(text: String) -> Value {
    serde_json::from_str(&text).unwrap_or(Value::String(text))
}

/// Reads stdin on its own thread, so closing stdin can stop a running request.
fn read_stdin() -> mpsc::Receiver<Input> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if tx.send(Input::Line(line)).is_err() {
                return;
            }
        }
        STDIN_CLOSED.store(true, Ordering::SeqCst);
        if let Some(handle) = HANDLE.get() {
            handle.terminate_execution();
        }
        tx.send(Input::Closed).ok();
    });
    rx
}

/// Parses one line into a request. Blank lines are None.
fn parse(line: &str) -> Option<Result<Value, String>> {
    if line.trim().is_empty() {
        return None; // tolerate blank lines when typing by hand
    }
    Some(serde_json::from_str(line).map_err(|error| format!("invalid request: {error}")))
}

/// Reads a required non-negative integer field of `init`.
fn limit(init: &Value, name: &str) -> Result<u64, String> {
    init.get(name)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("init needs a \"{name}\" integer"))
}

fn parse_init(init: &Value) -> Result<Init, String> {
    let prelude = init
        .get("prelude")
        .and_then(Value::as_str)
        .ok_or("init needs a \"prelude\" string")?;
    Ok(Init {
        prelude: prelude.to_string(),
        timeout: Duration::from_millis(limit(init, "timeout_ms")?),
        memory_mb: limit(init, "memory_mb")? as usize,
    })
}

/// Answers requests until a valid `init` arrives, and returns it.
fn wait_for_init(input: &mpsc::Receiver<Input>) -> Init {
    loop {
        let Ok(Input::Line(line)) = input.recv() else {
            std::process::exit(0)
        };
        let request = match parse(&line) {
            None => continue,
            Some(Ok(request)) => request,
            Some(Err(text)) => {
                emit(json!({ "error": text }));
                continue;
            }
        };
        let error = match (request.get("init"), request.get("call")) {
            (Some(init), None) => match parse_init(init) {
                Ok(init) => return init,
                Err(text) => text,
            },
            (None, Some(_)) => "send init first".to_string(),
            _ => "request needs exactly one of \"init\" or \"call\"".to_string(),
        };
        emit(json!({ "error": error }));
    }
}

/// Called by V8 as the heap nears its limit. Terminates the running JS and
/// raises the limit, so V8 has room to unwind. Without this V8 aborts the process.
unsafe extern "C" fn near_heap_limit(
    _data: *mut std::ffi::c_void,
    current_heap_limit: usize,
    _initial_heap_limit: usize,
) -> usize {
    OUT_OF_MEMORY.store(true, Ordering::SeqCst);
    if let Some(handle) = HANDLE.get() {
        handle.terminate_execution();
    }
    current_heap_limit * 2
}

/// Runs `f` with a watchdog that terminates the isolate after `timeout`.
fn with_deadline<T>(timeout: Duration, f: impl FnOnce() -> T) -> T {
    let (done, wait) = mpsc::channel::<()>();
    let handle = HANDLE.get().expect("isolate handle").clone();
    let watchdog = thread::spawn(move || {
        if wait.recv_timeout(timeout) == Err(RecvTimeoutError::Timeout) {
            TIMED_OUT.store(true, Ordering::SeqCst);
            handle.terminate_execution();
        }
    });
    let result = f();
    drop(done); // wakes the watchdog: Disconnected
    watchdog.join().ok();
    // A deadline that passed as `f` returned still counts.
    if TIMED_OUT.load(Ordering::SeqCst) {
        terminated();
    }
    result
}

/// Text for a caught exception: its stack if it has one, which starts with
/// "Name: message", or the value as a string.
fn error_text(scope: &v8::PinScope, exception: v8::Local<v8::Value>) -> String {
    if let Ok(object) = v8::Local::<v8::Object>::try_from(exception) {
        let key = v8::String::new(scope, "stack").unwrap();
        if let Some(stack) = object.get(scope, key.into())
            && stack.is_string()
        {
            return stack.to_rust_string_lossy(scope);
        }
    }
    exception.to_rust_string_lossy(scope)
}

/// What a TryCatch holds after a JS call returned None.
fn caught(tc: &v8::PinnedRef<v8::TryCatch<v8::HandleScope>>) -> Outcome {
    if tc.has_terminated() {
        return Outcome::Terminated;
    }
    match tc.exception() {
        Some(exception) => Outcome::Error(error_text(tc, exception)),
        None => Outcome::Terminated,
    }
}

/// Compiles and runs a classic script. Returns its completion value.
fn run_script<'s>(
    tc: &v8::PinnedRef<'s, v8::TryCatch<v8::HandleScope>>,
    source: &str,
    name: &str,
) -> Result<v8::Local<'s, v8::Value>, Outcome> {
    let source = v8::String::new(tc, source).ok_or(Outcome::Error("source too long".into()))?;
    let name = v8::String::new(tc, name).unwrap();
    let origin = v8::ScriptOrigin::new(
        tc,
        name.into(),
        0,
        0,
        false,
        0,
        None,
        false,
        false,
        false,
        None,
    );
    let script = v8::Script::compile(tc, source, Some(&origin)).ok_or_else(|| caught(tc))?;
    script.run(tc).ok_or_else(|| caught(tc))
}

/// Calls `object[name](arg)` with `object` as `this`.
fn call_method<'s>(
    tc: &v8::PinnedRef<'s, v8::TryCatch<v8::HandleScope>>,
    object: v8::Local<'s, v8::Object>,
    name: &str,
    arg: Option<&str>,
) -> Result<v8::Local<'s, v8::Value>, Outcome> {
    let key = v8::String::new(tc, name).unwrap();
    let value = object.get(tc, key.into()).ok_or_else(|| caught(tc))?;
    let Ok(function) = v8::Local::<v8::Function>::try_from(value) else {
        return Err(Outcome::Error(format!(
            "TypeError: prelude.{name} is not a function"
        )));
    };
    let args: Vec<v8::Local<v8::Value>> = match arg {
        Some(arg) => vec![v8::String::new(tc, arg).unwrap().into()],
        None => vec![],
    };
    function
        .call(tc, object.into(), &args)
        .ok_or_else(|| caught(tc))
}

/// One `call` request: the method, the microtask queue, then flush().
fn call(
    scope: &mut v8::PinScope,
    prelude: &v8::Global<v8::Object>,
    method: &str,
    arg: &str,
) -> Outcome {
    v8::scope!(let scope, scope);
    v8::tc_scope!(let tc, scope);
    let object = v8::Local::new(tc, prelude);
    if let Err(outcome) = call_method(tc, object, method, Some(arg)) {
        return outcome;
    }
    tc.perform_microtask_checkpoint();
    if tc.is_execution_terminating() {
        return Outcome::Terminated;
    }
    match call_method(tc, object, "flush", None) {
        Ok(text) => Outcome::Ok(text.to_rust_string_lossy(tc)),
        Err(outcome) => outcome,
    }
}

/// Runs one `call` request and builds its response.
fn respond(
    scope: &mut v8::PinScope,
    prelude: &v8::Global<v8::Object>,
    timeout: Duration,
    request: &Value,
) -> Value {
    let Some(method) = request.get("method").and_then(Value::as_str) else {
        return json!({ "error": "call needs a \"method\" string" });
    };
    // Re-serialize `arg` to JSON text: the prelude always receives JSON. Missing means null.
    let arg = request
        .get("arg")
        .cloned()
        .unwrap_or(Value::Null)
        .to_string();
    match with_deadline(timeout, || call(scope, prelude, method, &arg)) {
        Outcome::Ok(text) => json!({ "ok": ok_value(text) }),
        Outcome::Error(text) => json!({ "error": text }),
        Outcome::Terminated => terminated(),
    }
}

/// Strips the globals and runs the prelude. Returns its completion value.
fn load_prelude(
    scope: &mut v8::PinScope,
    prelude: &str,
) -> Result<v8::Global<v8::Object>, Outcome> {
    v8::scope!(let scope, scope);
    v8::tc_scope!(let tc, scope);
    run_script(tc, STRIP_GLOBALS, "strip-globals.js")?;
    let value = run_script(tc, prelude, PRELUDE_NAME)?;
    let object = v8::Local::<v8::Object>::try_from(value)
        .map_err(|_| Outcome::Error("TypeError: the prelude must evaluate to an object".into()))?;
    Ok(v8::Global::new(tc, object))
}

fn main() {
    if std::env::args().len() != 1 {
        eprintln!("usage: codemode-host");
        std::process::exit(2);
    }
    let input = read_stdin();
    let init = wait_for_init(&input);

    let platform = v8::new_default_platform(0, false).make_shared();
    v8::V8::initialize_platform(platform);
    v8::V8::initialize();

    let params = v8::CreateParams::default().heap_limits(0, init.memory_mb * 1024 * 1024);
    let isolate = &mut v8::Isolate::new(params);
    HANDLE.set(isolate.thread_safe_handle()).ok();
    // Stdin may have closed before the handle existed.
    if STDIN_CLOSED.load(Ordering::SeqCst) {
        std::process::exit(0);
    }
    isolate.add_near_heap_limit_callback(near_heap_limit, std::ptr::null_mut());
    // Microtasks run only when the host asks: after each method.
    isolate.set_microtasks_policy(v8::MicrotasksPolicy::Explicit);

    v8::scope!(let scope, isolate);
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);

    let prelude = match with_deadline(init.timeout, || load_prelude(scope, &init.prelude)) {
        Ok(prelude) => prelude,
        Err(Outcome::Error(text)) => trap(&format!("prelude failed: {text}")),
        Err(_) => terminated(),
    };
    emit(json!({ "ok": { "protocol": PROTOCOL, "engine": engine() } }));

    // One request per line until stdin closes.
    while let Ok(Input::Line(line)) = input.recv() {
        let response = match parse(&line) {
            None => continue,
            Some(Err(text)) => json!({ "error": text }),
            Some(Ok(request)) => match (request.get("init"), request.get("call")) {
                (None, Some(call)) => respond(scope, &prelude, init.timeout, call),
                (Some(_), None) => json!({ "error": "init was already sent" }),
                _ => json!({ "error": "request needs exactly one of \"init\" or \"call\"" }),
            },
        };
        emit(response);
    }
}
