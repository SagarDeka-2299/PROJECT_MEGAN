//! Build-time setup for the `vesperd` binary:
//!
//! 1. **`cfg(vpio)`** — set when macOS VoiceProcessingIO is the echo canceller
//!    (`aec-vpio` on macOS without `aec-webrtc`), so the source uses one short
//!    `#[cfg(vpio)]` instead of repeating the full predicate.
//! 2. **ONNX Runtime 1.30** — the runtime `ort 2.0.0-rc.11` dlopens
//!    (`load-dynamic`). Fetched once into the shared models dir (hash-pinned)
//!    like any model; `src/ort_runtime.rs` points `ORT_DYLIB_PATH` at it. It is
//!    never embedded in the binary. ≥ 1.29 is needed for CAM++ (the voice
//!    gate): 1.19–1.28 compute its embeddings wrong (every voice scores alike).
//!    Intel Macs stay on 1.23, the last build for them.
//! 3. **rpath** — with `sensevoice`, `sherpa-rs-sys` copies its own ORT 1.17
//!    next to the executable; `@executable_path` / `$ORIGIN` lets the loader
//!    find it.

use std::env;
use std::fs;

use vesper_build::Model;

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
    // One folder per release, so a new pin never finds the old (same-named) library.
    let lib_path = format!("{}/{lib}", archive.file.trim_end_matches(".tgz").trim_end_matches(".zip"));
    println!("cargo:rustc-env=VESPER_ORT_LIB={lib_path}");
    let Some(dir) = vesper_build::prepare() else { return };
    let target = dir.join(&lib_path);
    println!("cargo:rerun-if-changed={}", target.display());
    if target.is_file() {
        return;
    }
    let archive_path = dir.join(archive.file);
    if let Err(e) = vesper_build::fetch(&archive, &archive_path).and_then(|_| extract(&archive_path, lib, &target)) {
        panic!("ONNX Runtime {lib}: {e}\nURL: {}", archive.url);
    }
    fs::remove_file(&archive_path).ok();
}

/// `(archive, library file name inside it)` for the host target.
fn ort_artifact(os: &str, arch: &str) -> Option<(Model, &'static str)> {
    let (file, url, size, sha, lib) = match (os, arch) {
        ("macos", "aarch64") => ("onnxruntime/ort-osx-arm64-1.30.0.tgz", "https://github.com/microsoft/onnxruntime/releases/download/v1.30.0/onnxruntime-osx-arm64-1.30.0.tgz", 42_373_116, "6ebb5062a934537c352937821f9fe9718e7de1a2db1122a93dd363ffd53a7012", "libonnxruntime.1.30.0.dylib"),
        ("macos", "x86_64") => ("onnxruntime/ort-osx-x86_64-1.23.0.tgz", "https://github.com/microsoft/onnxruntime/releases/download/v1.23.0/onnxruntime-osx-x86_64-1.23.0.tgz", 11_621_905, "a8e43edcaa349cbfc51578a7fc61ea2b88793ccf077b4bc65aca58999d20cf0f", "libonnxruntime.1.23.0.dylib"),
        ("linux", "x86_64") => ("onnxruntime/ort-linux-x64-1.30.0.tgz", "https://github.com/microsoft/onnxruntime/releases/download/v1.30.0/onnxruntime-linux-x64-1.30.0.tgz", 11_306_877, "a5ed5a3cac51fbb2e90da632ae43d19212faaa20e76484e62bcb7c23ddb3b3fd", "libonnxruntime.so.1.30.0"),
        ("linux", "aarch64") => ("onnxruntime/ort-linux-aarch64-1.30.0.tgz", "https://github.com/microsoft/onnxruntime/releases/download/v1.30.0/onnxruntime-linux-aarch64-1.30.0.tgz", 10_269_495, "e16a27a8ed330bbc698df7330b0cf56e722f354e3bcc92118682c74ef3c3e3da", "libonnxruntime.so.1.30.0"),
        ("windows", "x86_64") => ("onnxruntime/ort-win-x64-1.30.0.zip", "https://github.com/microsoft/onnxruntime/releases/download/v1.30.0/onnxruntime-win-x64-1.30.0.zip", 82_645_522, "c6ba983baf5681af108599675d2a89c2d145512d02de28aed0bff177cd0ba949", "onnxruntime.dll"),
        _ => return None,
    };
    Some((Model { file, url, size, sha256: Some(sha) }, lib))
}

/// Stream the one library file out of the (tgz or zip) archive.
fn extract(archive: &std::path::Path, lib: &str, target: &std::path::Path) -> Result<(), String> {
    let staging = target.with_extension("partial");
    fs::create_dir_all(target.parent().unwrap_or(target)).map_err(|e| format!("create dir: {e}"))?;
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
