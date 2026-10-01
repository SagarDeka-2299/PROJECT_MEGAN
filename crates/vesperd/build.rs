//! Build-time setup for the `vesperd` binary:
//!
//! 1. **`cfg(vpio)`** — set when macOS VoiceProcessingIO is the echo canceller
//!    (`aec-vpio` on macOS without `aec-webrtc`), so the source uses one short
//!    `#[cfg(vpio)]` instead of repeating the full predicate.
//! 2. **ONNX Runtime 1.23** — the runtime `ort 2.0.0-rc.11` dlopens
//!    (`load-dynamic`). Fetched once into the shared models dir (hash-pinned)
//!    like any model; `src/ort_runtime.rs` points `ORT_DYLIB_PATH` at it. It is
//!    never embedded in the binary.
//! 3. **rpath** — with `sensevoice`, `sherpa-rs-sys` copies its own ORT 1.17
//!    next to the executable; `@executable_path` / `$ORIGIN` lets the loader
//!    find it.

use std::env;
use std::fs;

use vesper_build::Model;

const ORT_VERSION: &str = "1.23.0";

fn main() {
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let feature = |f: &str| env::var_os(format!("CARGO_FEATURE_{f}")).is_some();

    println!("cargo::rustc-check-cfg=cfg(vpio)");
    if os == "macos" && feature("AEC_VPIO") && !feature("AEC_WEBRTC") {
        println!("cargo:rustc-cfg=vpio");
    }

    if feature("SENSEVOICE") {
        match os.as_str() {
            "macos" => println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path/"),
            "linux" => println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN/"),
            _ => {}
        }
    }

    let Some((archive, lib)) = ort_artifact(&os, &arch) else {
        println!("cargo:warning=no prebuilt ONNX Runtime for {os}/{arch}; set ORT_DYLIB_PATH at runtime");
        return;
    };
    println!("cargo:rustc-env=VESPER_ORT_LIB=onnxruntime/{}", lib);
    let Some(dir) = vesper_build::prepare() else { return };
    let target = dir.join("onnxruntime").join(lib);
    println!("cargo:rerun-if-changed={}", target.display());
    if target.is_file() {
        return;
    }
    let archive_path = dir.join(archive.file);
    if let Err(e) = vesper_build::fetch(&archive, &archive_path).and_then(|_| extract(&archive_path, lib, &target)) {
        panic!("ONNX Runtime {ORT_VERSION}: {e}\nURL: {}", archive.url);
    }
    fs::remove_file(&archive_path).ok();
}

/// `(archive, library file name inside it)` for the host target.
fn ort_artifact(os: &str, arch: &str) -> Option<(Model, &'static str)> {
    let (file, url, size, sha, lib) = match (os, arch) {
        ("macos", "aarch64") => ("onnxruntime/ort-osx-arm64.tgz", "https://github.com/microsoft/onnxruntime/releases/download/v1.23.0/onnxruntime-osx-arm64-1.23.0.tgz", 9_962_096, "8182db0ebb5caa21036a3c78178f17fabb98a7916bdab454467c8f4cf34bcfdf", "libonnxruntime.1.23.0.dylib"),
        ("macos", "x86_64") => ("onnxruntime/ort-osx-x86_64.tgz", "https://github.com/microsoft/onnxruntime/releases/download/v1.23.0/onnxruntime-osx-x86_64-1.23.0.tgz", 11_621_905, "a8e43edcaa349cbfc51578a7fc61ea2b88793ccf077b4bc65aca58999d20cf0f", "libonnxruntime.1.23.0.dylib"),
        ("linux", "x86_64") => ("onnxruntime/ort-linux-x64.tgz", "https://github.com/microsoft/onnxruntime/releases/download/v1.23.0/onnxruntime-linux-x64-1.23.0.tgz", 8_257_032, "b6deea7f2e22c10c043019f294a0ea4d2a6c0ae52a009c34847640db75ec5580", "libonnxruntime.so.1.23.0"),
        ("linux", "aarch64") => ("onnxruntime/ort-linux-aarch64.tgz", "https://github.com/microsoft/onnxruntime/releases/download/v1.23.0/onnxruntime-linux-aarch64-1.23.0.tgz", 7_216_713, "0b9f47d140411d938e47915824d8daaa424df95a88b5f1fc843172a75168f7a0", "libonnxruntime.so.1.23.0"),
        ("windows", "x86_64") => ("onnxruntime/ort-win-x64.zip", "https://github.com/microsoft/onnxruntime/releases/download/v1.23.0/onnxruntime-win-x64-1.23.0.zip", 78_078_377, "72c23470310ec79a7d42d27fe9d257e6c98540c73fa5a1db1f67f538c6c16f2f", "onnxruntime.dll"),
        _ => return None,
    };
    Some((Model { file, url, size, sha256: Some(sha) }, lib))
}

/// Stream the one library file out of the (tgz or zip) archive.
fn extract(archive: &std::path::Path, lib: &str, target: &std::path::Path) -> Result<(), String> {
    let staging = target.with_extension("partial");
    let file = fs::File::open(archive).map_err(|e| format!("open archive: {e}"))?;
    let wanted = |name: &str| name.ends_with(&format!("/lib/{lib}"));
    if archive.extension().is_some_and(|e| e == "zip") {
        let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("zip: {e}"))?;
        let name = zip.file_names().find(|n| wanted(n)).map(str::to_string).ok_or(format!("{lib} not in archive"))?;
        let entry = zip.by_name(&name).map_err(|e| format!("zip entry: {e}"))?;
        vesper_build::stream_to_file(entry, &staging)?;
    } else {
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
        let entry = tar
            .entries()
            .map_err(|e| format!("tar: {e}"))?
            .filter_map(Result::ok)
            .find(|e| e.path().is_ok_and(|p| wanted(&p.to_string_lossy())))
            .ok_or(format!("{lib} not in archive"))?;
        vesper_build::stream_to_file(entry, &staging)?;
    }
    fs::rename(&staging, target).map_err(|e| format!("rename: {e}"))
}
