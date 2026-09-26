//! Points `ORT_DYLIB_PATH` at the ONNX Runtime library the build fetched into
//! the models dir (see `build.rs`), before any backend creates an ORT session.

/// Library path relative to the models dir (baked by `build.rs`).
const ORT_LIB: Option<&str> = option_env!("VESPER_ORT_LIB");

/// Set `ORT_DYLIB_PATH` unless the user already did. Call once at startup,
/// before other threads exist (`set_var` is not thread-safe).
pub fn init() -> anyhow::Result<()> {
    if std::env::var_os("ORT_DYLIB_PATH").is_some() {
        return Ok(());
    }
    let lib = ORT_LIB.ok_or_else(|| anyhow::anyhow!("no bundled ONNX Runtime for this target; set ORT_DYLIB_PATH"))?;
    let path = vesper::resolve_model!(lib, None)?;
    std::env::set_var("ORT_DYLIB_PATH", path);
    Ok(())
}
