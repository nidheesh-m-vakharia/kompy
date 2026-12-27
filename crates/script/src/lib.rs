//! JavaScript expressions on parameters, like After Effects expressions.
//!
//! An expression is a short script that returns a param's value each frame.
//! It runs in QuickJS (via rquickjs) with deterministic helpers (see
//! `prelude.js` and docs/expressions.md). The same frame always gives the
//! same value: no Math.random, no Date, seeded noise.
//!
//! Each expression is compiled once into a function and cached. Per-call
//! context (`time`, `frame`, `value`, ...) is passed as arguments rather than
//! globals, so `param()` can resolve other expressions re-entrantly without
//! disturbing the caller. A resolution stack detects cycles, and a time
//! budget (QuickJS interrupt handler) stops runaway scripts.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kompy_core::{Node, Project, Value};
use rquickjs::{Array, Context, Ctx, Function, Object, Runtime};

const PRELUDE: &str = include_str!("prelude.js");

/// What went wrong in an expression, and where.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[error("{}", self.describe())]
pub struct ScriptError {
    /// `name (id)` of the node, and the param.
    pub node: String,
    pub param: String,
    /// Position inside the expression text (1-based), when known.
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub message: String,
}

impl ScriptError {
    fn describe(&self) -> String {
        let at = match (self.line, self.column) {
            (Some(l), Some(c)) => format!(" (line {l}, column {c})"),
            (Some(l), None) => format!(" (line {l})"),
            _ => String::new(),
        };
        format!("expression on {}.{}{at}: {}", self.node, self.param, self.message)
    }
}

/// Where the context for host callbacks comes from during a resolve call:
/// the project (borrowed for the call) and the chain of params being
/// resolved, innermost last.
struct CallState {
    project: *const Project,
    compiled: *const Cache,
    stack: Vec<(String, String)>,
}

/// Compiled expressions live in the JS global `__exprs` (an array); this maps
/// "1:<expr>" (single expression) or "2:<expr>" (statements) to an index.
type Cache = Mutex<HashMap<String, u32>>;

thread_local! {
    // Set by `ScriptEngine::resolve` for the duration of one call on this
    // thread; the host functions read it. Null outside a call.
    static CALL: Cell<*mut CallState> = const { Cell::new(std::ptr::null_mut()) };
}

/// Restores the previous call state when a resolve call ends (nested calls
/// from `param()` reuse the outer state, so only the outermost sets it).
struct CallGuard {
    prev: *mut CallState,
}

impl Drop for CallGuard {
    fn drop(&mut self) {
        CALL.with(|c| c.set(self.prev));
    }
}

struct Shared {
    /// Milliseconds since `epoch` at which the current call must stop; 0 = none.
    deadline_ms: AtomicU64,
    epoch: Instant,
    budget: Mutex<Duration>,
}

/// One QuickJS runtime with the prelude loaded and a cache of compiled
/// expressions. Not shared between threads at once (callers own one each).
pub struct ScriptEngine {
    // Drop order matters: cached functions, then the context, then the
    // runtime (QuickJS asserts every object is gone when it frees).
    compiled: Cache,
    ctx: Context,
    shared: Arc<Shared>,
    _rt: Runtime,
}

fn err(node: &Node, param: &str, message: impl Into<String>) -> ScriptError {
    ScriptError { node: format!("{} ({})", node.name, node.id), param: param.to_string(), line: None, column: None, message: message.into() }
}

/// Wraps user code so it runs with the per-call context as locals. The code
/// starts on line 2, so reported lines are shifted by one. A single
/// expression is returned directly; statements go through `eval` so the last
/// statement's value is the result (like After Effects).
fn wrap(expr: &str, as_statements: bool) -> String {
    let head = "(function (__c) { const time = __c.time, frame = __c.frame, fps = __c.fps, duration = __c.duration, value = __c.value, self = __c.self, markers = __c.markers; const { wiggle, valueAtTime, param, loopCycle, loopPingPong, fade, popIn, slideIn, bob } = __bind(__c);";
    if as_statements {
        format!("{head}\nreturn eval(__c.src);\n}})")
    } else {
        format!("{head} return (\n{expr}\n); }})")
    }
}

impl ScriptEngine {
    pub fn new() -> Result<Self, String> {
        let rt = Runtime::new().map_err(|e| format!("starting the script engine: {e}"))?;
        rt.set_memory_limit(64 << 20);
        rt.set_max_stack_size(1 << 20);
        let shared = Arc::new(Shared { deadline_ms: AtomicU64::new(0), epoch: Instant::now(), budget: Mutex::new(Duration::from_millis(100)) });
        let s = shared.clone();
        rt.set_interrupt_handler(Some(Box::new(move || {
            let d = s.deadline_ms.load(Ordering::Relaxed);
            d != 0 && s.epoch.elapsed().as_millis() as u64 > d
        })));
        let ctx = Context::full(&rt).map_err(|e| format!("starting the script engine: {e}"))?;
        ctx.with(|ctx| -> Result<(), String> {
            ctx.eval::<(), _>(PRELUDE).map_err(|e| format!("loading the expression prelude: {}", exception_text(&ctx, e)))?;
            let g = ctx.globals();
            let vat = Function::new(ctx.clone(), vat_fn).map_err(|e| e.to_string())?;
            let par = Function::new(ctx.clone(), param_fn).map_err(|e| e.to_string())?;
            g.set("__exprs", Array::new(ctx.clone()).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
            g.set("__vat", vat).map_err(|e| e.to_string())?;
            g.set("__param", par).map_err(|e| e.to_string())?;
            Ok(())
        })?;
        Ok(Self { _rt: rt, ctx, shared, compiled: Mutex::new(HashMap::new()) })
    }

    /// How long one resolve call (including nested `param()` lookups) may run.
    pub fn set_budget(&self, budget: Duration) {
        *self.shared.budget.lock().unwrap() = budget;
    }

    /// Checks that `expr` compiles, without running it.
    pub fn check_syntax(&self, expr: &str) -> Result<(), (Option<u32>, Option<u32>, String)> {
        self.ctx.with(|ctx| {
            if ctx.eval::<Function, _>(wrap(expr, false)).is_ok() {
                return Ok(());
            }
            ctx.catch();
            // Statements: check them as a function body that returns nothing.
            match ctx.eval::<Function, _>(format!("(function () {{\n{expr}\n}})")) {
                Ok(_) => Ok(()),
                Err(e) => {
                    let (line, col, msg) = exception_parts(&ctx, e);
                    Err((line.map(|l| l.saturating_sub(1).max(1)), col, msg))
                }
            }
        })
    }

    /// The value of `param` on node `node_id` at `frame` (fractional for
    /// motion blur): its expression's result, or the static/keyframed value.
    pub fn resolve(&self, project: &Project, node_id: &str, param: &str, frame: f64) -> Result<Value, ScriptError> {
        let outer = CALL.with(|c| c.get());
        let mut state = CallState { project, compiled: &self.compiled, stack: Vec::new() };
        let _guard = if outer.is_null() {
            let budget = *self.shared.budget.lock().unwrap();
            let deadline = self.shared.epoch.elapsed() + budget;
            self.shared.deadline_ms.store(deadline.as_millis().max(1) as u64, Ordering::Relaxed);
            CALL.with(|c| c.set(&mut state));
            Some(CallGuard { prev: outer })
        } else {
            None
        };
        let r = self.ctx.with(|ctx| resolve_in(&ctx, node_id, param, frame));
        if outer.is_null() {
            self.shared.deadline_ms.store(0, Ordering::Relaxed);
        }
        r
    }

    /// Every param of a node resolved at `frame`.
    pub fn resolve_node(&self, project: &Project, node: &Node, frame: f64) -> Result<Vec<(String, Value)>, ScriptError> {
        node.params.keys().map(|k| Ok((k.clone(), self.resolve(project, &node.id, k, frame)?))).collect()
    }
}

/// Resolves within the engine's context; called for the top-level request
/// and re-entrantly from `param()`. The call state is only touched through
/// its pointer (never held borrowed across a script call), since nested
/// calls push and pop the same stack.
fn resolve_in(ctx: &Ctx<'_>, node_id: &str, param: &str, frame: f64) -> Result<Value, ScriptError> {
    let state = CALL.with(|c| c.get());
    // SAFETY: CALL points at the CallState on the stack of the outermost
    // `resolve` call on this thread, which outlives every nested call (its
    // guard clears CALL when it returns). Its project and cache pointers
    // borrow from that call's arguments and engine.
    let (project, compiled) = unsafe { (&*(*state).project, &*(*state).compiled) };
    let node = project
        .nodes
        .get(node_id)
        .or_else(|| project.find(node_id))
        .ok_or_else(|| ScriptError { node: node_id.into(), param: param.into(), line: None, column: None, message: "no such node".into() })?;
    let Some(p) = node.params.get(param) else {
        let names: Vec<_> = node.params.keys().cloned().collect();
        return Err(err(node, param, format!("no param named {param:?}; params: {}", names.join(", "))));
    };
    let Some(expr) = p.expression() else {
        return Ok(p.value_at(frame));
    };
    let key = (node.id.clone(), param.to_string());
    let (cycle, depth) = unsafe { ((*state).stack.contains(&key), (*state).stack.len()) };
    if cycle {
        let mut chain: Vec<String> = unsafe { (*state).stack.iter().map(|(n, p)| format!("{}.{p}", label(project, n))).collect() };
        chain.push(format!("{}.{param}", label(project, &node.id)));
        return Err(err(node, param, format!("expressions read each other in a cycle: {}", chain.join(" -> "))));
    }
    if depth >= 32 {
        return Err(err(node, param, "expressions are nested more than 32 deep through param()"));
    }
    let base = p.value_at(frame);
    unsafe { (*state).stack.push(key) };
    let out = run(ctx, compiled, project, node, param, expr, &base, frame);
    unsafe { (*state).stack.pop() };
    out
}

fn label(project: &Project, id: &str) -> String {
    project.nodes.get(id).map(|n| n.name.clone()).unwrap_or_else(|| id.to_string())
}

#[allow(clippy::too_many_arguments)]
fn run<'js>(
    ctx: &Ctx<'js>,
    compiled: &Cache,
    project: &Project,
    node: &Node,
    param: &str,
    expr: &str,
    base: &Value,
    frame: f64,
) -> Result<Value, ScriptError> {
    let fail = |line: Option<u32>, column: Option<u32>, message: String| ScriptError {
        node: format!("{} ({})", node.name, node.id),
        param: param.to_string(),
        line,
        column,
        message,
    };
    // Compile once per expression text; functions are kept in `__exprs`.
    let table: Array = ctx.globals().get("__exprs").map_err(|e| fail(None, None, e.to_string()))?;
    let lookup = |i: u32| -> Result<Function<'js>, ScriptError> { table.get(i as usize).map_err(|e| fail(None, None, e.to_string())) };
    let cached = {
        let cache = compiled.lock().unwrap();
        cache.get(&format!("1:{expr}")).map(|i| (*i, false)).or_else(|| cache.get(&format!("2:{expr}")).map(|i| (*i, true)))
    };
    let (func, statements) = match cached {
        Some((i, st)) => (lookup(i)?, st),
        None => {
            let (f, statements) = match ctx.eval::<Function, _>(wrap(expr, false)) {
                Ok(f) => (f, false),
                Err(_) => {
                    ctx.catch();
                    // Not a single expression: check it parses as statements
                    // (for a precise error), then run it through eval.
                    if let Err(e) = ctx.eval::<Function, _>(format!("(function () {{\n{expr}\n}})")) {
                        let (line, col, msg) = exception_parts(ctx, e);
                        return Err(fail(line.map(|l| l.saturating_sub(1).max(1)), col, msg));
                    }
                    (ctx.eval::<Function, _>(wrap(expr, true)).map_err(|e| fail(None, None, exception_text(ctx, e)))?, true)
                }
            };
            let i = table.len() as u32;
            table.set(i as usize, f.clone()).map_err(|e| fail(None, None, e.to_string()))?;
            compiled.lock().unwrap().insert(format!("{}:{expr}", if statements { 2 } else { 1 }), i);
            (f, statements)
        }
    };
    let st = &project.settings;
    let fps = st.frame_rate.as_f64();
    let c = Object::new(ctx.clone()).map_err(|e| fail(None, None, e.to_string()))?;
    let set = |o: &Object<'js>, k: &str, v: rquickjs::Value<'js>| o.set(k, v).map_err(|e| fail(None, None, e.to_string()));
    let num = |x: f64| rquickjs::Value::new_float(ctx.clone(), x);
    let time = frame / fps;
    set(&c, "time", num(time))?;
    set(&c, "frame", num(frame))?;
    set(&c, "fps", num(fps))?;
    set(&c, "duration", num(st.duration as f64 / fps))?;
    set(&c, "value", to_js(ctx, base).map_err(|e| fail(None, None, e.to_string()))?)?;
    set(&c, "id", rquickjs::String::from_str(ctx.clone(), &node.id).map_err(|e| fail(None, None, e.to_string()))?.into_value())?;
    set(&c, "param", rquickjs::String::from_str(ctx.clone(), param).map_err(|e| fail(None, None, e.to_string()))?.into_value())?;
    set(&c, "src", rquickjs::String::from_str(ctx.clone(), expr).map_err(|e| fail(None, None, e.to_string()))?.into_value())?;
    // Seed: differs per node and param, stable across runs.
    let seed = node.id.bytes().chain(param.bytes()).fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32)) % 100_000;
    set(&c, "seed", num(seed as f64))?;
    let keys = node.params.get(param).map(|p| p.keys()).unwrap_or(&[]);
    let (k0, k1) = match (keys.first(), keys.last()) {
        (Some(a), Some(b)) => (a.frame as f64 / fps, b.frame as f64 / fps),
        _ => (0.0, 0.0),
    };
    set(&c, "k0", num(k0))?;
    set(&c, "k1", num(k1))?;
    // self: the layer's name and timing.
    let me = Object::new(ctx.clone()).map_err(|e| fail(None, None, e.to_string()))?;
    let (t_in, t_out) = match node.time {
        Some(r) => (r.start as f64 / fps, r.end as f64 / fps),
        None => (0.0, st.duration as f64 / fps),
    };
    set(&me, "name", rquickjs::String::from_str(ctx.clone(), &node.name).map_err(|e| fail(None, None, e.to_string()))?.into_value())?;
    set(&me, "id", rquickjs::String::from_str(ctx.clone(), &node.id).map_err(|e| fail(None, None, e.to_string()))?.into_value())?;
    set(&me, "kind", rquickjs::String::from_str(ctx.clone(), &node.kind).map_err(|e| fail(None, None, e.to_string()))?.into_value())?;
    set(&me, "inPoint", num(t_in))?;
    set(&me, "outPoint", num(t_out))?;
    let progress = if t_out > t_in { ((time - t_in) / (t_out - t_in)).clamp(0.0, 1.0) } else { 0.0 };
    set(&me, "progress", num(progress))?;
    set(&c, "self", me.into_value())?;
    // markers: { name: { time, frame } }.
    let markers = Object::new(ctx.clone()).map_err(|e| fail(None, None, e.to_string()))?;
    for (name, m) in &project.markers {
        let o = Object::new(ctx.clone()).map_err(|e| fail(None, None, e.to_string()))?;
        set(&o, "time", num(m.frame as f64 / fps))?;
        set(&o, "frame", num(m.frame as f64))?;
        set(&markers, name, o.into_value())?;
    }
    set(&c, "markers", markers.into_value())?;

    let out: rquickjs::Value = match func.call((c,)) {
        Ok(v) => v,
        Err(e) => {
            let (line, col, msg) = exception_parts(ctx, e);
            // Statements run through eval: their lines are already 1-based
            // in the user's text; single expressions are shifted by one.
            let line = if statements { line } else { line.map(|l| l.saturating_sub(1).max(1)) };
            return Err(fail(line, col, msg));
        }
    };
    from_js(&out, base).map_err(|m| fail(None, None, m))
}

fn to_js<'js>(ctx: &Ctx<'js>, v: &Value) -> rquickjs::Result<rquickjs::Value<'js>> {
    use rquickjs::IntoJs;
    match v {
        Value::Number(n) => n.into_js(ctx),
        Value::Bool(b) => b.into_js(ctx),
        Value::String(s) => s.as_str().into_js(ctx),
        Value::Vec2(a) => a.to_vec().into_js(ctx),
        Value::Vec4(a) => a.to_vec().into_js(ctx),
        Value::Path(_) => Ok(rquickjs::Value::new_null(ctx.clone())),
    }
}

/// Converts the script's result to the param's type (taken from its base
/// value), with errors that say what was expected.
fn from_js(v: &rquickjs::Value, base: &Value) -> Result<Value, String> {
    let shape = |v: &rquickjs::Value| -> String {
        if v.is_array() {
            let n = v.as_object().and_then(|o| o.get::<_, usize>("length").ok()).unwrap_or(0);
            format!("an array of {n}")
        } else if v.is_undefined() {
            "undefined (did the last line produce a value?)".into()
        } else {
            format!("a {}", v.type_name())
        }
    };
    let finite = |x: f64| if x.is_finite() { Ok(x) } else { Err(format!("the result is {x}, which is not a finite number")) };
    let numbers = |v: &rquickjs::Value| -> Option<Vec<f64>> {
        let arr = v.as_array()?;
        (0..arr.len()).map(|i| arr.get::<rquickjs::Value>(i).ok().and_then(|x| x.as_number())).collect()
    };
    match base {
        Value::Number(_) => match v.as_number() {
            Some(x) => Ok(Value::Number(finite(x)?)),
            None => Err(format!("must return a number, got {}", shape(v))),
        },
        Value::Vec2(_) => match numbers(v) {
            Some(n) if n.len() == 2 => Ok(Value::Vec2([finite(n[0])?, finite(n[1])?])),
            _ => Err(format!("must return a point [x, y], got {}", shape(v))),
        },
        Value::Vec4(b) => match numbers(v) {
            Some(n) if n.len() == 4 => Ok(Value::Vec4([finite(n[0])?, finite(n[1])?, finite(n[2])?, finite(n[3])?])),
            Some(n) if n.len() == 3 => Ok(Value::Vec4([finite(n[0])?, finite(n[1])?, finite(n[2])?, b[3]])),
            _ => Err(format!("must return a color [r, g, b, a] (linear, 0..1), got {}", shape(v))),
        },
        other => Err(format!("expressions are not supported on {} params", other.shape())),
    }
}

fn exception_text(ctx: &Ctx, e: rquickjs::Error) -> String {
    exception_parts(ctx, e).2
}

/// Message and (line, column) of a JS exception, taken from the stack trace
/// QuickJS records (`at ... (<input>:line:col)`).
fn exception_parts(ctx: &Ctx, e: rquickjs::Error) -> (Option<u32>, Option<u32>, String) {
    if !matches!(e, rquickjs::Error::Exception) {
        return (None, None, e.to_string());
    }
    let v = ctx.catch();
    let Some(ex) = v.as_exception() else {
        let text = v.as_string().and_then(|s| s.to_string().ok()).unwrap_or_else(|| "a non-error value was thrown".into());
        return (None, None, format!("threw {text}"));
    };
    let name: String = ex.get::<_, String>("name").unwrap_or_default();
    let mut msg = ex.message().unwrap_or_default();
    if msg == "interrupted" {
        msg = "took longer than the time budget (an endless loop?); keep expressions to simple math".into();
    } else if !name.is_empty() && !msg.starts_with(&name) {
        msg = format!("{name}: {msg}");
    }
    let (mut line, mut col) = (None, None);
    if let Some(stack) = ex.stack() {
        for frame in stack.lines() {
            if let Some(i) = frame.rfind(':') {
                let rest = &frame[..i];
                if let Some(j) = rest.rfind(':') {
                    let c = frame[i + 1..].trim_end_matches(')').parse::<u32>().ok();
                    let l = rest[j + 1..].parse::<u32>().ok();
                    if l.is_some() {
                        line = l;
                        col = c;
                        break;
                    }
                }
            }
        }
    }
    (line, col, msg)
}

fn vat_fn<'js>(ctx: Ctx<'js>, id: String, param: String, t: f64) -> rquickjs::Result<rquickjs::Value<'js>> {
    host_value_at_time(&ctx, &id, &param, t)
}

fn param_fn<'js>(ctx: Ctx<'js>, node: String, param: String, t: f64) -> rquickjs::Result<rquickjs::Value<'js>> {
    host_param(&ctx, &node, &param, t)
}

fn host_value_at_time<'js>(ctx: &Ctx<'js>, id: &str, param: &str, t: f64) -> rquickjs::Result<rquickjs::Value<'js>> {
    let state = CALL.with(|c| c.get());
    if state.is_null() {
        return Err(rquickjs::Exception::throw_message(ctx, "valueAtTime is only available inside an expression"));
    }
    // SAFETY: see resolve_in.
    let project = unsafe { &*(*state).project };
    let Some(p) = project.nodes.get(id).and_then(|n| n.params.get(param)) else {
        return Err(rquickjs::Exception::throw_message(ctx, &format!("valueAtTime: no param {param:?} on {id}")));
    };
    let fps = project.settings.frame_rate.as_f64();
    to_js(ctx, &p.value_at(t * fps))
}

fn host_param<'js>(ctx: &Ctx<'js>, node: &str, param: &str, t: f64) -> rquickjs::Result<rquickjs::Value<'js>> {
    let state = CALL.with(|c| c.get());
    if state.is_null() {
        return Err(rquickjs::Exception::throw_message(ctx, "param() is only available inside an expression"));
    }
    // SAFETY: see resolve_in.
    let project = unsafe { &*(*state).project };
    let Some(target) = project.find(node) else {
        let names: Vec<_> = project.nodes.values().map(|n| n.name.clone()).collect();
        return Err(rquickjs::Exception::throw_message(ctx, &format!("param(): no node named {node:?}; nodes: {}", names.join(", "))));
    };
    let fps = project.settings.frame_rate.as_f64();
    match resolve_in(ctx, &target.id, param, t * fps) {
        Ok(v) => to_js(ctx, &v),
        Err(e) => Err(rquickjs::Exception::throw_message(ctx, &e.to_string())),
    }
}
