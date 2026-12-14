//! Tuning glibc's allocator so image buffers freed on workers go back to
//! the system.

use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether [`return_big_frees_to_system`] may run (see [`tune_allocator`]).
pub(super) static TUNE_ALLOCATOR: AtomicBool = AtomicBool::new(true);
/// Run by the first task spawned in the process.
pub(super) static ALLOCATOR_TUNED: Once = Once::new();

/// Whether shellous may tune glibc's allocator for image work when the
/// first task is spawned (on by default; nothing to tune with other C
/// libraries).
///
/// glibc gives each thread that allocates its own arena, and its default
/// threshold for mapping big allocations grows with the sizes freed (up to
/// 32 MB). After a few image decodes on workers, buffers that size come
/// from the arenas, which keep the memory after it is freed: 150 thumbnail
/// decodes left 220-270 MB behind after the workers exited. Shellous
/// therefore sets a fixed 1 MB `M_MMAP_THRESHOLD`, so every allocation that
/// big gets its own mapping, unmapped on free: the same run keeps 13-18 MB,
/// and peaks 100 MB lower.
///
/// That setting is process-wide. Turn it off if your program tunes malloc
/// itself or has allocation patterns it hurts (many short-lived buffers just
/// over 1 MB pay for a mapping each). It is also skipped when the
/// environment sets the threshold (`MALLOC_MMAP_THRESHOLD_`, or
/// `glibc.malloc.mmap_threshold` in `GLIBC_TUNABLES`), and pointless with a
/// `#[global_allocator]` of your own.
///
/// Call it before the first task is spawned; later calls change nothing
/// (and log a warning).
pub fn tune_allocator(on: bool) {
    TUNE_ALLOCATOR.store(on, Ordering::Relaxed);
    if ALLOCATOR_TUNED.is_completed() {
        tracing::warn!(on, "tune_allocator called after the first task was spawned: no effect");
    }
}

/// Sets glibc's mmap threshold as [`tune_allocator`] describes, unless
/// turned off. Process-wide; run once, when the first task is spawned.
pub(super) fn return_big_frees_to_system() {
    #[cfg(target_env = "gnu")]
    {
        if !TUNE_ALLOCATOR.load(Ordering::Relaxed) {
            tracing::debug!("allocator left as is: turned off");
            return;
        }
        let tunables = std::env::var_os("GLIBC_TUNABLES").unwrap_or_default();
        if std::env::var_os("MALLOC_MMAP_THRESHOLD_").is_some()
            || tunables.to_string_lossy().contains("glibc.malloc.mmap_threshold")
        {
            tracing::debug!("allocator left as is: the environment sets the mmap threshold");
            return;
        }
        // SAFETY: mallopt only changes glibc's allocation strategy; it is
        // safe to call at any time.
        unsafe {
            libc::mallopt(libc::M_MMAP_THRESHOLD, 1 << 20);
        }
    }
}
