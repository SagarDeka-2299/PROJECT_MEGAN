//! Downloads TWO ONNX Runtime shared libraries because the workspace has
//! two consumers with incompatible version requirements:
//!
//! * **sherpa-rs-sys** (SenseVoice STT) is linked against ONNX Runtime
//!   1.17.1 with an `@rpath/libonnxruntime.1.17.1.dylib` reference baked
//!   into the binary at link time. dyld must resolve that at exec time —
//!   we satisfy it by shipping `libonnxruntime.1.17.1.dylib` next to the
//!   executable.
//!
//! * **`ort = "2.0.0-rc.11"`** dlopens its dylib at runtime (via
//!   `ORT_DYLIB_PATH`) and refuses to attach to anything older than the
//!   1.23.x series — its `ORT_API_VERSION = 23`. We extract a 1.23.0
//!   build into the cache directory and point `ORT_DYLIB_PATH` at it
//!   from `embedded_onnx.rs`.
//!
//! Both dylibs are also embedded into the binary via `include_bytes!`
//! (see `src/embedded_onnx.rs`) so a stripped binary stays self-contained.

use std::env;
use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;

/// Version sherpa-rs-sys 0.6.8 was linked against. Must be reachable via
/// `@rpath` at exec time.
const SHERPA_VERSION: &str = "1.17.1";
/// Version `ort 2.0.0-rc.11` expects at runtime (its API version is 23,
/// which maps to ONNX Runtime 1.23.x).
const ORT_VERSION: &str = "1.23.0";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=VESPER_MODEL_CACHE_DIR");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap();
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR not set"));
    let cache = env::var_os("VESPER_MODEL_CACHE_DIR").map(PathBuf::from);

    // ── Embed link rpaths so `./vesper` finds libonnxruntime.1.17.1.dylib at
    // launch. (sherpa-rs-sys baked an unresolved @rpath into the binary;
    // dyld must resolve at exec time, before main() runs.)
    match target_os.as_str() {
        "macos" => {
            println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path/");
            println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path/../lib/");
            if let Some(home) = env::var_os("HOME") {
                let cache_path = PathBuf::from(home)
                    .join("Library/Caches/vesper/onnxruntime");
                println!("cargo:rustc-link-arg=-Wl,-rpath,{}", cache_path.display());
            }
        }
        "linux" => {
            println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN/");
            println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN/../lib/");
        }
        _ => {}
    }

    // ── Download both versions ─────────────────────────────────────────────
    for version in [SHERPA_VERSION, ORT_VERSION] {
        let (url, inner_path, dylib_name) =
            platform_artifact(&target_os, &target_arch, version)
                .expect("unsupported host target");

        let target = out_dir.join(&dylib_name);

        // OUT_DIR / VESPER_MODEL_CACHE_DIR fast paths.
        if !target.exists() {
            if let Some(c) = cache.as_ref() {
                let cached = c.join(&dylib_name);
                if cached.exists() {
                    fs::copy(&cached, &target).expect("copy cached dylib");
                }
            }
        }
        if !target.exists() {
            eprintln!("onnxruntime: downloading {url}");
            let mut resp = ureq::get(&url)
                .call()
                .expect("GET onnxruntime archive")
                .into_reader();
            let mut archive = Vec::new();
            resp.read_to_end(&mut archive).expect("read archive");

            let bytes = extract_dylib(&target_os, &archive, &inner_path);
            {
                let staging = target.with_extension("partial");
                fs::File::create(&staging)
                    .expect("create staging")
                    .write_all(&bytes)
                    .expect("write dylib");
                fs::rename(&staging, &target).expect("rename dylib");
            }
            if let Some(c) = cache.as_ref() {
                fs::create_dir_all(c).ok();
                fs::copy(&target, c.join(&dylib_name)).ok();
            }
        }

        // ── Mirror only the SHERPA dylib next to the executable.
        // ort's dylib is dlopen()'d from the cache dir at runtime — having
        // it as a sidecar would just cause "loaded twice" warnings.
        if version == SHERPA_VERSION {
            if let Some(profile_dir) = out_dir.ancestors().nth(3) {
                let beside = profile_dir.join(&dylib_name);
                fs::copy(&target, &beside).ok();
            }
        }
    }
}

fn platform_artifact(
    target_os: &str,
    target_arch: &str,
    version: &str,
) -> Option<(String, String, String)> {
    let (slug, dylib) = match (target_os, target_arch) {
        ("macos", "aarch64") => ("osx-arm64", format!("libonnxruntime.{version}.dylib")),
        ("macos", "x86_64") => ("osx-x86_64", format!("libonnxruntime.{version}.dylib")),
        ("linux", "x86_64") => ("linux-x64", format!("libonnxruntime.so.{version}")),
        ("linux", "aarch64") => ("linux-aarch64", format!("libonnxruntime.so.{version}")),
        ("windows", "x86_64") => ("win-x64", "onnxruntime.dll".to_string()),
        _ => return None,
    };
    let url = format!(
        "https://github.com/microsoft/onnxruntime/releases/download/v{version}/onnxruntime-{slug}-{version}.{ext}",
        ext = if target_os == "windows" { "zip" } else { "tgz" },
    );
    let inner = if target_os == "windows" {
        format!("onnxruntime-{slug}-{version}/lib/{dylib}")
    } else {
        format!("onnxruntime-{slug}-{version}/lib/{dylib}")
    };
    Some((url, inner, dylib))
}

fn extract_dylib(target_os: &str, archive: &[u8], inner_path: &str) -> Vec<u8> {
    if target_os == "windows" {
        let reader = std::io::Cursor::new(archive);
        let mut zip = zip::ZipArchive::new(reader).expect("zip open");
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i).expect("zip entry");
            if entry.name() == inner_path {
                let mut bytes = Vec::with_capacity(entry.size() as usize);
                entry.read_to_end(&mut bytes).expect("read zip entry");
                return bytes;
            }
        }
        panic!("`{inner_path}` not found in archive");
    } else {
        let gz = flate2::read::GzDecoder::new(archive);
        let mut tar = tar::Archive::new(gz);
        for entry in tar.entries().expect("tar entries") {
            let mut entry = entry.expect("tar entry");
            let path = entry.path().expect("tar path").into_owned();
            // Newer ORT releases (>= 1.22) prefix entries with `./`; older
            // ones don't. Match against both shapes.
            let s = path.to_string_lossy();
            if s == inner_path || s == format!("./{inner_path}") {
                let mut bytes = Vec::new();
                entry.read_to_end(&mut bytes).expect("read tar entry");
                return bytes;
            }
        }
        panic!("`{inner_path}` not found in tarball");
    }
}
