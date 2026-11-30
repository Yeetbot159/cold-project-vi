//! The pipelines whose compile ended a process, so that it is never asked of this one again.
//!
//! `amdxc64.dll`, the Radeon driver's compiler, took this engine down inside one compute pipeline on
//! 29/11/2026 and went on taking it down at every start: `55444e47aca39e3e9282587702a0d5b9` (compute
//! `f16876929fa64f9f`) was in the early list the runs preload, the pipeline library had nothing to load for
//! it (a compile that dies stores nothing), so the run compiled it — and died — at every start. The farm
//! (`victory warm`, in child processes) already writes the pipelines it dies on to `pipelines\warm-bad.txt`,
//! and the runs never read that file: that is the loop this closes.
//!
//! Two records, both in the cache's `pipelines` folder:
//!
//! 1. `warm-bad.txt`, the farm's own (`<key> <why>` a line). Read here, and added to.
//! 2. `compile-making.txt` and `compile-made.txt`, this engine's: a key is written to the first *before* its
//!    compile and to the second after it came back. A key in the first and not the second is a compile that
//!    ended the process, which is what the next start reads — the crash itself cannot write anything.
//!
//! What is refused is one pipeline, once, by name: the draw goes without it, as one whose pipeline does not
//! translate does. Nothing else is touched.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use victory_gpu::pipeline::{set_compiled, set_probe};

/// The cache's `pipelines` folder, as `victory warm` knows it.
fn folder() -> Option<PathBuf> {
    static FOLDER: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOLDER
        .get_or_init(|| {
            let cfg = victory_core::Config::load().ok()?;
            Some(cfg.cache_subdir("shaders").ok()?.with_file_name("pipelines"))
        })
        .clone()
}

static BAD: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
static ASKED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

fn keys_in(path: &Path) -> HashSet<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        // The lists hold two shapes (32 hex for a title pipeline's key, 64 for a shader's container), and are
        // compared as written: lower case, with nothing around them.
        .map(|k| k.trim().trim_matches(|c: char| c == '"' || c == ',' || c == ';').to_ascii_lowercase())
        .filter(|k| (k.len() == 16 || k.len() == 32 || k.len() == 64) && k.bytes().all(|b| b.is_ascii_hexdigit()))
        .collect()
}

/// What ended a process on this pipeline, if anything: the farm's list first, then this engine's own record of
/// a compile that never came back.
fn poison(ids: &[String]) -> Option<&'static str> {
    let Some(dir) = folder() else { return None };
    let bad = BAD.get_or_init(|| Mutex::new(keys_in(&dir.join("warm-bad.txt"))));
    let bad = bad.lock().unwrap_or_else(|e| e.into_inner());
    if ids.iter().any(|id| bad.contains(&id.to_ascii_lowercase())) {
        return Some("a compile of it ended a process before (pipelines\\warm-bad.txt)");
    }
    None
}

/// A compile of `key` that started and never came back, from the record the run before this one left: what is
/// in `compile-making.txt` and not in `compile-made.txt`.
fn ask(ids: &[String]) -> Option<&'static str> {
    if let Some(why) = poison(ids) {
        return Some(why);
    }
    let Some(key) = ids.first().map(String::as_str) else { return None };
    let Some(dir) = folder() else { return None };
    let making = keys_in(&dir.join("compile-making.txt"));
    if !making.contains(key) {
        return None;
    }
    let made = keys_in(&dir.join("compile-made.txt"));
    if made.contains(key) {
        return None;
    }
    // It ended the process that wrote it: named where the farm's own deaths go, so the children skip it too.
    add_bad(&dir, key, "a compile of it ended the engine's process");
    BAD.get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.to_owned());
    Some("a compile of it ended the engine's process before")
}

fn add_bad(dir: &Path, key: &str, why: &str) {
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("warm-bad.txt")) {
        let _ = writeln!(file, "{key} {why}");
    }
}

fn note(path: PathBuf, key: &str) {
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{key}");
    }
}

/// Called by the engine before a compile: `Some` for a pipeline that must not be compiled here.
fn refuses(ids: &[String]) -> Option<&'static str> {
    let Some(key) = ids.first().map(String::as_str) else { return None };
    // Asked once per pipeline per run: the second asking is the same answer, from the file read the first time.
    if !ASKED.get_or_init(|| Mutex::new(HashSet::new())).lock().unwrap_or_else(|e| e.into_inner()).insert(key.to_owned()) {
        return None;
    }
    if let Some(why) = ask(ids) {
        tracing::warn!(key, "a host pipeline is left out: {why}; the draw goes without it");
        return Some(why);
    }
    if let Some(dir) = folder() {
        note(dir.join("compile-making.txt"), key);
    }
    None
}

/// Called by the engine when a compile came back: the pipeline exists, so the record stops counting it.
fn compiled(key: &str) {
    if let Some(dir) = folder() {
        note(dir.join("compile-made.txt"), key);
    }
}

/// Wires this record into the engine: which pipeline a compile is for, and whether it may be tried at all.
pub fn install() {
    set_probe(refuses);
    set_compiled(compiled);
    let Some(dir) = folder() else { return };
    // The run before died on a compile: the record is read now, before any pipeline is asked for, and what it
    // names is added to the farm's list.
    let making = keys_in(&dir.join("compile-making.txt"));
    let made = keys_in(&dir.join("compile-made.txt"));
    let died: Vec<&String> = making.iter().filter(|k| !made.contains(*k)).collect();
    if !died.is_empty() {
        for key in died {
            tracing::warn!(key, "a compile of this pipeline ended the previous run of the engine; it is left out of this one");
            add_bad(&dir, key, "a compile of it ended the engine's process");
        }
    }
    // Both files start again with this run: what is in them from here on is this one's.
    let _ = std::fs::write(dir.join("compile-making.txt"), "");
    let _ = std::fs::write(dir.join("compile-made.txt"), "");
}

#[cfg(test)]
mod tests {
    use super::keys_in;

    /// What the record says about a key: a compile that started and never came back is the one the next start
    /// leaves out, and a compile that came back is not — however the list spells it, and whatever else was
    /// pasted into it.
    #[test]
    fn a_compile_that_never_came_back_is_the_one_left_out() {
        let dir = std::env::temp_dir().join(format!("vi-poison-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Three shapes a list may hold: a 16-hex shader, a 32-hex title pipeline key, a 64-hex container hash.
        let short = "7b956e1f6d56609f";
        let key = "60d0074ae0dad34b208aed9744357b73";
        let long = "265b5a90a9b340ff20a269848f8ca78c2a7a961512a1da6debfdfe5a7b2d7f50";
        std::fs::write(dir.join("compile-making.txt"), format!("{short}
{key}
")).unwrap();
        std::fs::write(dir.join("compile-made.txt"), format!("{short}
")).unwrap();
        let making = keys_in(&dir.join("compile-making.txt"));
        let made = keys_in(&dir.join("compile-made.txt"));
        assert!(making.contains(short) && made.contains(short), "a compile that came back");
        assert!(making.contains(key) && !made.contains(key), "a compile that did not");
        // The farm's own list, as it is written (`<key> <why>`) and as a pasted one may be: upper case, quoted.
        std::fs::write(dir.join("warm-bad.txt"), format!("{key} the driver's compiler ended a child
\"{}\", {long}
not-a-hash
", long.to_ascii_uppercase())).unwrap();
        let bad = keys_in(&dir.join("warm-bad.txt"));
        assert!(bad.contains(key), "the key, by its first token");
        assert!(bad.contains(long), "a pasted 64-hex hash, lower case, unquoted");
        assert!(bad.contains(&long.to_ascii_uppercase().to_ascii_lowercase()));
        assert_eq!(bad.len(), 2, "a word that is not a hash is not an identifier");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
