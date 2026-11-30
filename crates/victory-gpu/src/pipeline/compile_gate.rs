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

// What a compile is for, on the thread making it (`None` outside a compile): the title's key first (the log's
// `make <key>`), then each shader by its short hash and by the full hash of its container, so a list naming any
// of those shapes is understood.
thread_local! {
    static IDS: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
}

/// What else can answer for a pipeline's compile: `Some(reason)` when a child ended on it, `None` when the
/// compile is this process's to try. Set once, by the app.
static PROBE: OnceLock<fn(&[String]) -> Option<&'static str>> = OnceLock::new();

/// Asks `probe` about every pipeline compiled on this thread for as long as `f` runs. (The compile happens
/// inside `f`, on this thread, so what it is for never travels further than the call.)
pub(crate) fn with_ids<T>(ids: Vec<String>, f: impl FnOnce() -> T) -> T {
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            IDS.with(|k| *k.borrow_mut() = None);
        }
    }
    IDS.with(|k| *k.borrow_mut() = Some(ids));
    let _clear = Clear;
    f()
}

/// Sets what answers for a compile ([`PROBE`]).
pub fn set_probe(probe: fn(&[String]) -> Option<&'static str>) {
    let _ = PROBE.set(probe);
}

/// What hears that a compile came back (a child of the app's own records it, so a compile that ends this
/// process is never asked for twice).
static COMPILED: OnceLock<fn(&str)> = OnceLock::new();

/// Sets what hears of a compile that came back ([`COMPILED`]).
pub fn set_compiled(compiled: fn(&str)) {
    let _ = COMPILED.set(compiled);
}

/// A compile came back — with a host pipeline or refused — for what is being compiled on this thread. Only a
/// compile that never comes back is a compiler that ended the process, so this is written on both.
pub(crate) fn finished() {
    if let (Some(hear), Some(ids)) = (COMPILED.get(), IDS.with(|k| k.borrow().clone()))
        && let Some(key) = ids.first()
    {
        hear(key);
    }
}

/// Why this pipeline must not be compiled here, or `None` to compile it.
pub(crate) fn refuses(name: &str) -> Option<&'static str> {
    // (The name is the library's own; what is refused is decided from the title's identifiers.)
    let _ = name;
    let ids = IDS.with(|k| k.borrow().clone())?;
    (PROBE.get()?)(&ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One test, because the probe is set once for the process (`OnceLock`, as the app sets it): a listed
    /// identifier refuses in either shape the lists hold — the 32-hex title key the log names, and a 64-hex
    /// shader — and a pipeline with nothing listed compiles as before.
    #[test]
    fn either_shape_of_a_listed_identifier_is_refused() {
        // The file holds both shapes (warm-bad.txt, 30/11/2026): `f30b9e3487c89e01c32f46ca81745386` and
        // `265b5a90a9b340ff20a269848f8ca78c2a7a961512a1da6debfdfe5a7b2d7f50`.
        const LISTED_KEY: &str = "f30b9e3487c89e01c32f46ca81745386";
        const LISTED_SHADER: &str = "265b5a90a9b340ff20a269848f8ca78c2a7a961512a1da6debfdfe5a7b2d7f50";
        fn probe(ids: &[String]) -> Option<&'static str> {
            ids.iter().any(|id| id == LISTED_KEY || id == LISTED_SHADER).then_some("a compile of it ended the engine's process before")
        }
        set_probe(probe);
        // The title key, as the log's `make 60d0074a…` gives it.
        assert_eq!(
            with_ids(vec![LISTED_KEY.to_owned(), "7b956e1f6d56609f".to_owned()], || refuses("name")),
            Some("a compile of it ended the engine's process before")
        );
        // A shader, by the 64-hex hash of its container, when the key is not listed.
        assert_eq!(
            with_ids(vec!["60d0074ae0dad34b208aed9744357b73".to_owned(), LISTED_SHADER.to_owned()], || refuses("name")),
            Some("a compile of it ended the engine's process before")
        );
        // Nothing listed: compiled, as before.
        assert_eq!(with_ids(vec!["60d0074ae0dad34b208aed9744357b73".to_owned()], || refuses("name")), None);
        // Outside a compile there is nothing to refuse.
        assert_eq!(refuses("name"), None);
        // And what a compile that came back reports is its key, so the record stops counting it.
        fn heard(key: &str) {
            assert_eq!(key, LISTED_KEY);
        }
        set_compiled(heard);
        with_ids(vec![LISTED_KEY.to_owned()], finished);
    }
}
