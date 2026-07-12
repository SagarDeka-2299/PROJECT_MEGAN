//! Bakes `libonnxruntime` into the binary for **`ort 2.0.0-rc.11`** and points
//! `ORT_DYLIB_PATH` at the extracted file before any session is created.
//!
//! Important: this file embeds the `1.23.0` build — that's the minimum
//! ORT version `ort 2.0.0-rc.11` accepts (its `ORT_API_VERSION = 23`). The
//! separate `1.17.1` build that `sherpa-rs-sys` links against at compile
//! time is shipped as a sidecar next to the executable (handled by
//! `build.rs`'s `cargo:rustc-link-arg=-Wl,-rpath,@executable_path/`) and is
//! resolved by dyld at load time, before this module runs.

use std::fs;
use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context, Result};

#[cfg(all(target_os = "macos", any(target_arch = "aarch64", target_arch = "x86_64")))]
const ORT_DYLIB_NAME: &str = "libonnxruntime.1.23.0.dylib";
#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
const ORT_DYLIB_NAME: &str = "libonnxruntime.so.1.23.0";
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
const ORT_DYLIB_NAME: &str = "onnxruntime.dll";

#[cfg(all(target_os = "macos", any(target_arch = "aarch64", target_arch = "x86_64")))]
static ORT_DYLIB_BYTES: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/libonnxruntime.1.23.0.dylib"));
#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
static ORT_DYLIB_BYTES: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/libonnxruntime.so.1.23.0"));
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
static ORT_DYLIB_BYTES: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/onnxruntime.dll"));

fn cache_root() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("vesper")
        .join("onnxruntime")
}

/// Extract the embedded ONNX Runtime dylib (1.19.2, what `ort` wants) to the
/// cache dir and point `ORT_DYLIB_PATH` at it. Idempotent — safe to call on
/// every launch.
///
/// Also clears any stale `1.17.1` dylib from the cache dir to avoid the
/// "duplicate ObjC class" warning sherpa-rs vs ort used to print when both
/// versions sat next to each other in the cache.
pub fn ensure_onnx_dylib() -> Result<PathBuf> {
    // Honour any pre-existing user override.
    if let Ok(p) = std::env::var("ORT_DYLIB_PATH") {
        let path = PathBuf::from(&p);
        if path.exists() { return Ok(path); }
    }

    let dir = cache_root();
    fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;

    // Migrate-away from previous-version cache extracts — without this the
    // dyld @rpath search would still pick up an outdated copy.
    for stale in [
        "libonnxruntime.1.17.1.dylib",
        "libonnxruntime.so.1.17.1",
        "libonnxruntime.1.19.2.dylib",
        "libonnxruntime.so.1.19.2",
    ] {
        let p = dir.join(stale);
        if p.exists() {
            let _ = fs::remove_file(&p);
        }
    }

    let target = dir.join(ORT_DYLIB_NAME);
    let needs_write = match fs::metadata(&target) {
        Ok(m) => m.len() as usize != ORT_DYLIB_BYTES.len(),
        Err(_) => true,
    };
    if needs_write {
        let staging = target.with_extension("partial");
        {
            let mut f = fs::File::create(&staging)
                .with_context(|| format!("create {}", staging.display()))?;
            f.write_all(ORT_DYLIB_BYTES)
                .with_context(|| format!("write {}", staging.display()))?;
            f.sync_data().ok();
        }
        fs::rename(&staging, &target)
            .with_context(|| format!("rename → {}", target.display()))?;
    }

    std::env::set_var("ORT_DYLIB_PATH", &target);
    Ok(target)
}
