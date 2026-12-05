//! Picks the one EGL vendor library (Mesa or NVIDIA) that drives the
//! compositor's GPU, before libEGL loads.
//!
//! glvnd loads every installed vendor when a display is created. On a hybrid
//! laptop that maps the whole NVIDIA driver (~100 MB RSS) into a shell that
//! only renders on the iGPU, and can wake the dGPU. Pointing glvnd at a
//! single vendor file through `__EGL_VENDOR_LIBRARY_FILENAMES` avoids both.

use std::path::{Path, PathBuf};

const FILENAMES_VAR: &str = "__EGL_VENDOR_LIBRARY_FILENAMES";
const DIRS_VAR: &str = "__EGL_VENDOR_LIBRARY_DIRS";

/// Standard glvnd vendor directories, NixOS first.
const VENDOR_DIRS: [&str; 4] = [
    "/run/opengl-driver/share/glvnd/egl_vendor.d",
    "/etc/glvnd/egl_vendor.d",
    "/usr/share/glvnd/egl_vendor.d",
    "/usr/local/share/glvnd/egl_vendor.d",
];

/// Restricts glvnd to the vendor for `main_device` (a `dev_t`).
///
/// Does nothing if the user already set either glvnd variable, or if the
/// driver or a matching vendor file cannot be found.
///
/// # Safety
///
/// Sets an environment variable: no other thread may be running.
pub(crate) unsafe fn restrict_to_device(main_device: u64) {
    if std::env::var_os(FILENAMES_VAR).is_some() || std::env::var_os(DIRS_VAR).is_some() {
        tracing::debug!("EGL vendor set by the environment, not selecting");
        return;
    }
    let Some(driver) = kernel_driver(main_device) else {
        tracing::debug!(main_device, "kernel driver of the compositor GPU unknown");
        return;
    };
    // NVIDIA's proprietary driver ships its own EGL; every other DRM driver
    // (i915, xe, amdgpu, nouveau, virtio, ARM SoCs) is Mesa.
    let library = if driver == "nvidia" { "libEGL_nvidia" } else { "libEGL_mesa" };
    let Some(file) = find_vendor_file(library) else {
        tracing::debug!(driver, library, "no glvnd vendor file found, loading all vendors");
        return;
    };
    tracing::info!(driver, vendor = %file.display(), "loading only the compositor GPU's EGL vendor");
    // SAFETY: the caller guarantees no other thread is running.
    unsafe { std::env::set_var(FILENAMES_VAR, &file) };
}

/// Kernel driver name for a DRM device node, e.g. `xe` or `nvidia`.
fn kernel_driver(dev: u64) -> Option<String> {
    let path = format!("/sys/dev/char/{}:{}/device/driver", dev_major(dev), dev_minor(dev));
    let target = std::fs::read_link(path).ok()?;
    Some(target.file_name()?.to_str()?.to_owned())
}

fn find_vendor_file(library: &str) -> Option<PathBuf> {
    let xdg = std::env::var("XDG_DATA_DIRS").unwrap_or_default();
    let xdg_dirs =
        xdg.split(':').filter(|d| !d.is_empty()).map(|d| Path::new(d).join("glvnd/egl_vendor.d"));
    VENDOR_DIRS.iter().map(PathBuf::from).chain(xdg_dirs).find_map(|dir| {
        let mut files: Vec<_> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).collect();
        files.sort(); // glvnd's priority order: numeric prefix
        files.into_iter().find(|f| {
            f.extension().is_some_and(|e| e == "json")
                && std::fs::read_to_string(f).is_ok_and(|json| json.contains(library))
        })
    })
}

/// `major(3)` for a Linux `dev_t`.
fn dev_major(dev: u64) -> u32 {
    (((dev >> 32) & 0xffff_f000) | ((dev >> 8) & 0x0000_0fff)) as u32
}

/// `minor(3)` for a Linux `dev_t`.
fn dev_minor(dev: u64) -> u32 {
    (((dev >> 12) & 0xffff_ff00) | (dev & 0x0000_00ff)) as u32
}
