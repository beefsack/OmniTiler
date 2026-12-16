//! Embed the application icon in the shipping `omnitiler.exe`.
//!
//! Only the `windows-product` binary on a Windows target gets a
//! resource: the `.rc` file is compiled with the Windows SDK resource
//! compiler (`rc.exe`) into a `.res` file in `OUT_DIR`, and cargo is
//! told to pass that file to the linker for the `omnitiler` binary.
//! Every other build (Linux, feature off) is a no-op and never needs
//! a resource compiler. No runtime code depends on this; it only
//! sets the executable's icon.

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    if env::var_os("CARGO_FEATURE_WINDOWS_PRODUCT").is_none()
        || env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
    {
        println!("cargo:rerun-if-changed=build.rs");
        return;
    }

    let manifest_dir = PathBuf::from(
        env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR for build scripts"),
    );
    let rc_file = manifest_dir.join("omnitiler.rc");
    let icon_file = manifest_dir.join("../../assets/icons/omnitiler.ico");
    // Real inputs only, so an icon change re-embeds it.
    println!("cargo:rerun-if-changed={}", rc_file.display());
    println!("cargo:rerun-if-changed={}", icon_file.display());
    println!("cargo:rerun-if-env-changed=RC");

    assert!(
        icon_file.is_file(),
        "windows-product build needs the executable icon at {}; \
         it is a checked-in asset, not a generated file",
        icon_file.display()
    );
    let rc_exe = find_rc_exe().unwrap_or_else(|| {
        panic!(
            "rc.exe not found: install the Windows SDK (resource compiler \
             component), activate a Visual Studio environment that puts it \
             on PATH, or set RC to its full path"
        )
    });

    let res_file =
        PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR for build scripts"))
            .join("omnitiler.res");
    let status = Command::new(&rc_exe)
        .arg("/fo")
        .arg(&res_file)
        .arg(&rc_file)
        .status()
        .unwrap_or_else(|err| {
            panic!(
                "failed to run resource compiler {}: {err}",
                rc_exe.display()
            )
        });
    assert!(
        status.success(),
        "resource compiler {} failed on {}",
        rc_exe.display(),
        rc_file.display()
    );
    println!("cargo:rustc-link-arg-bin=omnitiler={}", res_file.display());
}

/// Locate `rc.exe`: `$RC` wins, then PATH (a Visual Studio environment
/// puts the SDK compiler there), then `$WindowsSdkVerBinPath`, then
/// the newest installed Windows SDK. The resource is
/// architecture-neutral, so the SDK subdirectory is chosen from the
/// host the compiler must run on, not the target.
fn find_rc_exe() -> Option<PathBuf> {
    if let Some(rc) = env::var_os("RC") {
        return Some(PathBuf::from(rc));
    }
    if let Some(path) = env::var_os("PATH") {
        for dir in env::split_paths(&path) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let arch = sdk_arch(&env::var("HOST").ok()?)?;
    if let Some(dir) = env::var_os("WindowsSdkVerBinPath") {
        let candidate = PathBuf::from(dir).join(arch).join("rc.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    ["ProgramFiles(x86)", "ProgramFiles"]
        .iter()
        .filter_map(|var| env::var_os(*var))
        .flat_map(|program_files| {
            let bin = PathBuf::from(program_files)
                .join("Windows Kits")
                .join("10")
                .join("bin");
            std::fs::read_dir(bin).into_iter().flatten()
        })
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let version = parse_version(&entry.file_name().to_string_lossy())?;
            let candidate = entry.path().join(arch).join("rc.exe");
            candidate.is_file().then_some((version, candidate))
        })
        .max_by(|(a, _), (b, _)| a.cmp(b))
        .map(|(_, path)| path)
}

/// The SDK subdirectory holding the resource compiler for a host.
fn sdk_arch(host: &str) -> Option<&'static str> {
    if host.starts_with("x86_64") {
        Some("x64")
    } else if host.starts_with("aarch64") {
        Some("arm64")
    } else {
        None
    }
}

/// Parse an SDK version directory name (`10.0.22621.0`) for ordering;
/// anything else is not a version directory.
fn parse_version(name: &str) -> Option<Vec<u64>> {
    name.split('.').map(|part| part.parse().ok()).collect()
}
