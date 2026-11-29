//! Whether a host pipeline's compile may be attempted in this process at all.
//!
//! `amdxc64.dll`, the Radeon driver's shader compiler, has ended this process inside a first-time host
//! pipeline twice (27/11 and 29/11/2026: `amdxc64.dll+0x861b9f`, a compute pipeline, frames running up
//! through `library::pipeline`'s compile and `CreateComputePipelineState`). A process cannot survive that,
//! and the pipeline cannot be made anywhere but here — the title's device is this process's.
//!
//! So the question is asked somewhere else first. The app sets a probe ([`set_probe`]) that makes the same
//! pipeline in a child process of its own (the `victory warm --these <n>` the engine already farms pipeline
//! making out to), and answers whether the compile ended it. A child that ends costs one pipeline; this
//! process never compiles that pipeline, says so once by name, and the draw goes without it, as a draw
//! whose pipeline does not translate does.
//!
//! The probe is asked once per pipeline and only where the library had nothing to load: everything else is
//! the library's own work and never reaches it.

use std::cell::RefCell;
use std::sync::OnceLock;

// The title's key for the pipeline being compiled on this thread (`None` outside a compile).
thread_local! {
    static KEY: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// What else can answer for a pipeline's compile: `Some(reason)` when a child ended on it, `None` when the
/// compile is this process's to try. Set once, by the app.
static PROBE: OnceLock<fn(&str) -> Option<&'static str>> = OnceLock::new();

/// Asks `probe` about every pipeline compiled on this thread for as long as `f` runs. (The compile happens
/// inside `f`, on this thread, so the key never travels further than the call.)
pub(crate) fn with_key<T>(key: &str, f: impl FnOnce() -> T) -> T {
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            KEY.with(|k| *k.borrow_mut() = None);
        }
    }
    KEY.with(|k| *k.borrow_mut() = Some(key.to_owned()));
    let _clear = Clear;
    f()
}

/// Sets what answers for a compile ([`PROBE`]).
pub fn set_probe(probe: fn(&str) -> Option<&'static str>) {
    let _ = PROBE.set(probe);
}

/// What hears that a compile came back (a child of the app's own records it, so a compile that ends this
/// process is never asked for twice).
static COMPILED: OnceLock<fn(&str)> = OnceLock::new();

/// Sets what hears of a compile that came back ([`COMPILED`]).
pub fn set_compiled(compiled: fn(&str)) {
    let _ = COMPILED.set(compiled);
}

/// A compile came back: the pipeline exists in this process.
pub(crate) fn compiled() {
    if let (Some(hear), Some(key)) = (COMPILED.get(), KEY.with(|k| k.borrow().clone())) {
        hear(&key);
    }
}

/// Why this pipeline must not be compiled here, or `None` to compile it.
pub(crate) fn refuses(name: &str) -> Option<&'static str> {
    let key = KEY.with(|k| k.borrow().clone())?;
    (PROBE.get()?)(&key).filter(|_| {
        // Said once per pipeline, by the library, which knows the name too.
        let _ = name;
        true
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One test, because the probe is set once for the process (`OnceLock`, as the app sets it): the decision
    /// is the probe's own per key, and a key with nothing known about it compiles as before.
    #[test]
    fn a_key_the_probe_names_is_refused_and_nothing_else_is() {
        fn probe(key: &str) -> Option<&'static str> {
            match key {
                "ended" => Some("the driver's compiler ended a child process on it"),
                _ => None,
            }
        }
        set_probe(probe);
        assert_eq!(
            with_key("ended", || refuses("name")),
            Some("the driver's compiler ended a child process on it")
        );
        assert_eq!(with_key("fine", || refuses("name")), None);
        // Outside a compile there is no key, so nothing is refused.
        assert_eq!(refuses("name"), None);
        // The key lasts exactly as long as the compile that set it.
        assert_eq!(with_key("ended", || refuses("name")), Some("the driver's compiler ended a child process on it"));
        assert_eq!(refuses("name"), None);
        // And a compile that comes back is heard by the app's own record, by the same key.
        fn heard(_key: &str) {}
        set_compiled(heard);
        with_key("ended", compiled);
    }
}
