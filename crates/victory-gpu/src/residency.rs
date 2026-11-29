//! Host-memory admission for speculative texture work and reusable upload storage.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
static PRESSURED: AtomicBool = AtomicBool::new(false);
static HEADROOM: AtomicU64 = AtomicU64::new(u64::MAX);

fn memory_status() -> Option<MEMORYSTATUSEX> {
    // SAFETY: the API initializes the fields of a correctly sized structure.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    (unsafe { GlobalMemoryStatusEx(&mut status) } != 0).then_some(status)
}

// The texture sweep may run for seconds inside a single submitted frame.
static NEXT_COMMIT_SAMPLE: AtomicU64 = AtomicU64::new(0);
static AVAILABLE_COMMIT: AtomicU64 = AtomicU64::new(u64::MAX);
static RETRY_UPLOAD_AT: AtomicU64 = AtomicU64::new(0);

pub(crate) fn allocation_error(error: &windows::core::Error) {
    if error.code() == windows::Win32::Foundation::E_OUTOFMEMORY {
        RETRY_UPLOAD_AT.fetch_max(crate::host::coarse_ms().saturating_add(500), Ordering::Relaxed);
    }
}

thread_local! {
    static STAGING_DEFERRED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn note_staging_deferred() {
    STAGING_DEFERRED.set(true);
}

pub(crate) fn take_staging_deferred() -> bool {
    STAGING_DEFERRED.replace(false)
}

pub(crate) fn upload_refused() -> bool {
    crate::host::coarse_ms() < RETRY_UPLOAD_AT.load(Ordering::Relaxed)
}

fn sample_commit(now: u64) -> u64 {
    let next = NEXT_COMMIT_SAMPLE.load(Ordering::Relaxed);
    if now >= next
        && NEXT_COMMIT_SAMPLE
            .compare_exchange(next, now.saturating_add(32), Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        && let Some(status) = memory_status()
    {
        AVAILABLE_COMMIT.store(status.ullAvailPageFile, Ordering::Relaxed);
    }
    AVAILABLE_COMMIT.load(Ordering::Relaxed)
}

fn has_upload_reserve(commit: u64, bake: bool) -> bool {
    // Keep a protective floor against Rust/game OOM aborts without starving
    // bindless world textures or one-shot ped decoration bakes when steady-state
    // commit headroom sits in the 1-4 GiB range on 32 GiB hosts.
    commit >= if bake { 256 * MIB } else { 512 * MIB }
}

fn has_growth_reserve(commit: u64, bake: bool) -> bool {
    // Growing a fresh 64 MiB upload block for speculative bindless prefetch
    // requires more headroom than reusing slices already committed inside the
    // staging pool.
    commit >= if bake { 256 * MIB } else { 1024 * MIB }
}

/// Leave commit for game allocations and submissions already in flight while
/// still letting bindless textures and one-shot material bakes upload.
pub(crate) fn admit_texture_pass(bake: bool) -> bool {
    let now = crate::host::coarse_ms();
    if now < RETRY_UPLOAD_AT.load(Ordering::Relaxed) {
        return false;
    }
    has_upload_reserve(sample_commit(now), bake)
}

// The PC's memory shared with the card is a segment of its own, where upload heaps are billed, and it is
// less than half the card's on a 16 GB PC: 7,413 MB against 15,419 MB (session-20261129-122750.log). The
// commit sample above says nothing about it, so a session grew its staging to 9,067 MB of write-combined
// upload memory while 33 GB of commit was still free, and every allocation after that was refused.
static NEXT_SHARED_SAMPLE: AtomicU64 = AtomicU64::new(0);
static SHARED: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
static SHARED_KNOWN: AtomicBool = AtomicBool::new(false);

/// The shared segment's budget and what is in use in it, sampled as often as the commit is.
fn sample_shared(now: u64) -> Option<[u64; 2]> {
    let next = NEXT_SHARED_SAMPLE.load(Ordering::Relaxed);
    if now >= next
        && NEXT_SHARED_SAMPLE
            .compare_exchange(next, now.saturating_add(250), Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        && let Some([_, _, budget, in_use]) = crate::host::host().and_then(|h| h.video_memory())
    {
        SHARED[0].store(budget, Ordering::Relaxed);
        SHARED[1].store(in_use, Ordering::Relaxed);
        SHARED_KNOWN.store(true, Ordering::Relaxed);
    }
    SHARED_KNOWN
        .load(Ordering::Relaxed)
        .then(|| [SHARED[0].load(Ordering::Relaxed), SHARED[1].load(Ordering::Relaxed)])
}

/// The line the shared segment's use is weighed against: its budget less what our own uploads and the
/// system still need, never under 90 % of it (the shape of the card's own, `resource::line_for`).
fn shared_line(budget: u64) -> u64 {
    budget.saturating_sub((768 * MIB).max(budget / 20)).max(budget / 100 * 90)
}

/// Whether the shared segment has room for more of ours. Nothing known about it answers yes: a card whose
/// DXGI query fails must not lose its textures.
fn has_shared_room(shared: Option<[u64; 2]>) -> bool {
    shared.is_none_or(|[budget, in_use]| budget == 0 || in_use <= shared_line(budget))
}

/// Whether the staging allocator may commit a brand-new OS upload buffer
/// (reusing existing free ranges in already-committed pool blocks stays open
/// whenever `admit_texture_pass` is true), which the shared segment must also have room for.
pub(crate) fn allow_staging_growth(bake: bool) -> bool {
    let now = crate::host::coarse_ms();
    if now < RETRY_UPLOAD_AT.load(Ordering::Relaxed) {
        return false;
    }
    has_growth_reserve(sample_commit(now), bake) && has_shared_room(sample_shared(now))
}

/// [`has_shared_room`] as of the last sample: for the host copies of textures, which need a staging slice.
pub(crate) fn shared_room_now() -> bool {
    has_shared_room(sample_shared(crate::host::coarse_ms()))
}

pub(crate) fn limited_host_ram() -> bool {
    static LIMITED: OnceLock<bool> = OnceLock::new();
    *LIMITED.get_or_init(|| memory_status().is_some_and(|s| s.ullTotalPhys <= 32 * GIB))
}

fn next_pressure(was: bool, physical: u64, commit: u64) -> bool {
    let (enter, leave) = pressure_lines();
    if was {
        physical < leave || commit < 6 * GIB
    } else {
        physical <= enter || commit <= 4 * GIB
    }
}

/// Free physical memory at or under which texture prefetch is limited, and
/// over which the limit ends: 3 and 5 GiB, or `VICTORY_PRESSURE_FREE_MB` and
/// `VICTORY_PRESSURE_CLEAR_MB`. With 32 GB the title and this layer leave
/// about 2 GiB free, so at 3 GiB the limit never ended and textures arrived
/// at a trickle (RTX 5070 Ti laptop, 2026-11-26).
fn pressure_lines() -> (u64, u64) {
    static LINES: OnceLock<(u64, u64)> = OnceLock::new();
    *LINES.get_or_init(|| {
        let mb = |name: &str| std::env::var(name).ok().and_then(|v| v.trim().parse::<u64>().ok()).map(|mb| mb << 20);
        let enter = mb("VICTORY_PRESSURE_FREE_MB").unwrap_or(3 * GIB);
        let leave = mb("VICTORY_PRESSURE_CLEAR_MB").unwrap_or(5 * GIB).max(enter);
        (enter, leave)
    })
}

/// Called by the once-per-second submission sweep. A failed sample keeps the last good state.
pub(crate) fn refresh() {
    let Some(status) = memory_status() else { return };
    let (physical, commit) = (status.ullAvailPhys, status.ullAvailPageFile);
    HEADROOM.store(physical.min(commit), Ordering::Relaxed);
    let was = pressured();
    let pressure = next_pressure(was, physical, commit);
    if pressure != was {
        PRESSURED.store(pressure, Ordering::Relaxed);
        if pressure {
            tracing::warn!(
                pid = std::process::id(),
                frame = crate::frame::current(),
                physical_free_mib = physical >> 20,
                available_commit_mib = commit >> 20,
                buffer_mirror_span_mib = crate::shadow::live_span_bytes() >> 20,
                texture_staging_mib = crate::texture::live_staging_bytes() >> 20,
                spare_scratch_mib = crate::host::ALIVE[4].load(Ordering::Relaxed) >> 20,
                game_filled_gpu_texture_mib = crate::resource::KINDS[1].load(Ordering::Relaxed) >> 20,
                "host memory pressure: limiting texture prefetch and idle upload storage"
            );
        } else {
            tracing::info!(physical_free_mib = physical >> 20, available_commit_mib = commit >> 20, "host memory pressure cleared");
        }
    }
}

pub(crate) fn headroom() -> Option<u64> {
    let bytes = HEADROOM.load(Ordering::Relaxed);
    (bytes != u64::MAX).then_some(bytes)
}

pub(crate) fn pressured() -> bool {
    PRESSURED.load(Ordering::Relaxed)
}

/// True when OS commit headroom is critically low (< 1.5 GiB) or an allocation
/// just failed with `E_OUTOFMEMORY`, requiring emergency throttling.
pub(crate) fn critical_commit() -> bool {
    let now = crate::host::coarse_ms();
    now < RETRY_UPLOAD_AT.load(Ordering::Relaxed) || sample_commit(now) < 1536 * MIB
}

/// A soft per-frame admission limit. A single texture can cross it. The
/// queue retains unserved slots so they can be retried on later frames.
pub(crate) fn prefetch_limit(bytes: u64, pressure: bool, critical: bool, limited: bool, staging: u64) -> u64 {
    if critical {
        bytes.min(16 << 20)
    } else if pressure || (limited && staging >= GIB) {
        bytes.min(64 << 20)
    } else {
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bake_and_lookahead_leave_room_for_live_game_allocations() {
        for (commit, bake, lookahead, growth) in [
            (128 * MIB, false, false, false),
            (256 * MIB, true, false, false),
            (512 * MIB, true, true, false),
            (768 * MIB, true, true, false),
            (1024 * MIB, true, true, true),
        ] {
            assert_eq!(has_upload_reserve(commit, true), bake);
            assert_eq!(has_upload_reserve(commit, false), lookahead);
            assert_eq!(has_growth_reserve(commit, false), growth);
        }
    }

    #[test]
    fn the_shared_segment_is_weighed_where_upload_heaps_are_billed() {
        // (The failing session: 7,571 MB in use of a 7,413 MB shared budget, and the card's own segment half
        // empty — the guard it was weighed against said 5,822 MB of 15,419 MB and let staging grow to 9 GB.)
        assert!(!has_shared_room(Some([7_413 * MIB, 7_571 * MIB])));
        // Over the line, under the budget: refused too, so the last blocks of room are kept back.
        assert!(!has_shared_room(Some([7_413 * MIB, 7_000 * MIB])));
        // A healthy machine: the same headroom this allowed before, and a bigger one.
        assert!(has_shared_room(Some([7_413 * MIB, 2_000 * MIB])));
        assert!(has_shared_room(Some([15_419 * MIB, 6_000 * MIB])));
        // Nothing known (DXGI refused the query): nothing changes.
        assert!(has_shared_room(None));
        // The line keeps 768 MB or a twentieth back, never under 90 % of the budget.
        assert_eq!(shared_line(7_413 * MIB), (7_413 * MIB) / 100 * 90);
        assert_eq!(shared_line(2_000 * MIB), 1_800 * MIB);
        assert_eq!(shared_line(40_000 * MIB), 38_000 * MIB);
    }

    #[test]
    fn either_constraint_enters_pressure_and_both_must_recover() {
        assert!(next_pressure(false, 12 * GIB, 4 * GIB));
        assert!(next_pressure(false, 3 * GIB, 16 * GIB));
        assert!(next_pressure(true, 4 * GIB, 7 * GIB));
        assert!(next_pressure(true, 6 * GIB, 5 * GIB));
        assert!(!next_pressure(true, 5 * GIB, 6 * GIB));
        assert!(!next_pressure(false, 4 * GIB, 5 * GIB));
    }

    #[test]
    fn prefetch_respects_existing_budgets_and_resumes_after_recovery() {
        assert_eq!(prefetch_limit(512 << 20, false, false, true, GIB), 64 << 20);
        assert_eq!(prefetch_limit(512 << 20, false, false, true, GIB - 1), 512 << 20);
        assert_eq!(prefetch_limit(512 << 20, false, false, false, 2 * GIB), 512 << 20);
        assert_eq!(prefetch_limit(0, true, true, false, 0), 0);
        assert_eq!(prefetch_limit(8 << 20, true, true, false, 0), 8 << 20);
        assert_eq!(prefetch_limit(512 << 20, true, false, false, 0), 64 << 20);
        assert_eq!(prefetch_limit(512 << 20, true, true, false, 0), 16 << 20);
        assert_eq!(prefetch_limit(192 << 20, false, false, false, 0), 192 << 20);
    }
}
