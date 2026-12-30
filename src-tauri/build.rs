use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap();
    let manifest_path = Path::new(&manifest_dir);
    let project_root = manifest_path.parent().unwrap();

    println!("cargo:rerun-if-changed=../src");
    println!("cargo:rerun-if-changed=../index.html");
    println!("cargo:rerun-if-changed=../package.json");
    println!("cargo:rerun-if-changed=../vite.config.ts");
    println!("cargo:rerun-if-changed=../tailwind.config.js");
    println!("cargo:rerun-if-changed=../postcss.config.js");

    let is_windows = cfg!(windows);
    let npm_cmd = if is_windows { "npm.cmd" } else { "npm" };

    // Ensure dependencies are installed
    if !project_root.join("node_modules").exists() {
        println!("cargo:warning=Installing frontend dependencies...");
        let status = Command::new(npm_cmd)
            .arg("install")
            .current_dir(project_root)
            .status()
            .expect("Failed to execute npm install");

        if !status.success() {
            panic!("Frontend dependency installation failed");
        }
    }

    // Get git commit count and hash for versioning
    set_git_version_info(project_root);

    // Clean up macOS AppleDouble files (._*) from capabilities directory before tauri_build scans it.
    // These files are created when extracting a zip on Windows that was created on macOS.
    clean_apple_double_files(manifest_path.join("capabilities").as_path());

    // ==========================================================================
    // GPU EMBEDDING DISABLED - The following ONNX-related build steps are
    // commented out. To re-enable, uncomment these and the corresponding
    // dependency blocks in Cargo.toml.
    // ==========================================================================
    
    // // Link clang runtime on macOS for ONNX Runtime CoreML support
    // #[cfg(target_os = "macos")]
    // link_macos_clang_runtime();

    // // Copy ONNX Runtime DLLs to binaries directory on Windows for bundling
    // #[cfg(target_os = "windows")]
    // copy_onnx_runtime_dlls(manifest_path);

    // Stage the foundry-local-sdk native runtime libraries (downloaded by the SDK's own
    // build.rs into its OUT_DIR) into a stable directory the Tauri bundler can include,
    // so packaged releases run on machines without the cargo target dir present.
    copy_foundry_native_libs(manifest_path);

    // Stage the Microsoft VC++ redistributable that the Windows installer hook runs.
    stage_vcredist(manifest_path, project_root);

    // Stage the database helper that the release signs and the Windows installer carries.
    stage_toolbox(manifest_path, project_root);

    // Windows unit-test programs have no application manifest, so the loader binds them to
    // the old comctl32.dll v5.82. rfd imports TaskDialogIndirect, which only v6 exports, and
    // the program dies at start-up (STATUS_ENTRYPOINT_NOT_FOUND) before running a test.
    // Delay-loading comctl32 defers that lookup until the function is first called, which
    // the tests never do. The real app gets Common Controls v6 from Tauri's own manifest,
    // so it is unaffected. (A linker-embedded manifest would clash with Tauri's for the app,
    // and `rustc-link-arg-tests` does not apply to unit tests inside the library.)
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        println!("cargo:rustc-link-lib=dylib=delayimp");
        println!("cargo:rustc-link-arg=/DELAYLOAD:comctl32.dll");
    }

    tauri_build::build()
}

/// Remove macOS AppleDouble files (._*) from a directory.
/// These files are created when copying files to non-HFS volumes (e.g., when extracting a zip).
/// They contain invalid UTF-8 and cause tauri_build to fail when scanning the capabilities directory.
fn clean_apple_double_files(dir: &Path) {
    if !dir.exists() {
        return;
    }

    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let file_name_str = file_name.to_string_lossy();
            if file_name_str.starts_with("._") {
                let path = entry.path();
                if let Err(e) = fs::remove_file(&path) {
                    println!(
                        "cargo:warning=Failed to remove AppleDouble file {:?}: {}",
                        path, e
                    );
                } else {
                    println!(
                        "cargo:warning=Removed macOS AppleDouble file: {:?}",
                        file_name_str
                    );
                }
            }
        }
    }
}

/// Get git commit count and short hash, export as environment variables
fn set_git_version_info(project_root: &Path) -> u32 {
    // Get git commit count
    let commit_count = Command::new("git")
        .args(["rev-list", "--count", "HEAD"])
        .current_dir(project_root)
        .output()
        .ok()
        .and_then(|output| {
            if output.status.success() {
                String::from_utf8(output.stdout)
                    .ok()
                    .and_then(|s| s.trim().parse::<u32>().ok())
            } else {
                None
            }
        })
        .unwrap_or(0);

    // Get short git hash
    let git_hash = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(project_root)
        .output()
        .ok()
        .and_then(|output| {
            if output.status.success() {
                String::from_utf8(output.stdout).ok().map(|s| s.trim().to_string())
            } else {
                None
            }
        })
        .unwrap_or_else(|| "unknown".to_string());

    // Export as environment variables for use in Rust code
    println!("cargo:rustc-env=PLUGABLE_CHAT_GIT_COUNT={}", commit_count);
    println!("cargo:rustc-env=PLUGABLE_CHAT_GIT_HASH={}", git_hash);

    // CI passes the tag and the full commit id in the environment. Preferred over asking git: it
    // cannot be wrong on a shallow checkout, and the tag (with its -rcN) is what users were given.
    for var in ["PLUGABLE_CHAT_RELEASE_TAG", "PLUGABLE_CHAT_GIT_SHA"] {
        println!("cargo:rerun-if-env-changed={var}");
        if let Ok(value) = env::var(var) {
            let value = value.trim();
            if !value.is_empty() {
                println!("cargo:rustc-env={var}={value}");
            }
        }
    }
    if env::var("PLUGABLE_CHAT_GIT_SHA").map(|v| v.trim().is_empty()).unwrap_or(true) {
        let full = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(project_root)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if let Some(full) = full {
            println!("cargo:rustc-env=PLUGABLE_CHAT_GIT_SHA={full}");
        }
    }
    // A local build with uncommitted edits must not look like the clean commit it started from.
    let dirty = Command::new("git")
        .args(["status", "--porcelain", "--untracked-files=no"])
        .current_dir(project_root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| !o.stdout.is_empty())
        .unwrap_or(false)
        // CI regenerates tracked files (icons) before building, which is not "uncommitted work".
        && env::var("GITHUB_ACTIONS").map(|v| v != "true").unwrap_or(true);
    println!("cargo:rustc-env=PLUGABLE_CHAT_GIT_DIRTY={dirty}");
    println!("cargo:rerun-if-changed=../.git/HEAD");
    println!(
        "cargo:rustc-env=PLUGABLE_CHAT_BUILD_TIME={}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    );

    commit_count
}

/// Link the clang runtime library on macOS for ONNX Runtime CoreML support.
///
/// The pre-built ONNX Runtime binaries with CoreML use `@available()` checks which
/// require the `___isPlatformVersionAtLeast` symbol from Apple's clang runtime.
/// Rust's default linker invocation doesn't include this library, so we need to
/// explicitly add it.
///
/// This function dynamically finds the correct clang version directory to work
/// across different Xcode versions (clang/16, clang/17, clang/18, etc.).
/// 
/// NOTE: GPU EMBEDDING DISABLED - This function is currently unused. To re-enable,
/// uncomment the call site in main() and the ort dependencies in Cargo.toml.
#[cfg(target_os = "macos")]
#[allow(dead_code)]
fn link_macos_clang_runtime() {
    // Find the Xcode Developer directory using xcode-select
    let developer_output = Command::new("xcode-select").args(["-p"]).output();

    let toolchain_base = match developer_output {
        Ok(output) if output.status.success() => {
            // xcode-select -p gives us: /Applications/Xcode.app/Contents/Developer
            let developer_path = String::from_utf8_lossy(&output.stdout).trim().to_string();
            Path::new(&developer_path)
                .join("Toolchains")
                .join("XcodeDefault.xctoolchain")
                .join("usr")
                .join("lib")
                .join("clang")
        }
        _ => {
            println!("cargo:warning=xcode-select not available, cannot find clang runtime");
            return;
        }
    };

    // Find the clang version directory (e.g., clang/17, clang/18)
    let clang_version_dir = match fs::read_dir(&toolchain_base) {
        Ok(entries) => {
            let mut versions: Vec<_> = entries
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().map(|ft| ft.is_dir()).unwrap_or(false))
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().to_string();
                    // Parse version number (could be "17", "17.0.0", etc.)
                    name.split('.').next()?.parse::<u32>().ok().map(|v| (v, e.path()))
                })
                .collect();

            // Sort by version number descending, use the latest
            versions.sort_by(|a, b| b.0.cmp(&a.0));
            versions.into_iter().next().map(|(_, path)| path)
        }
        Err(e) => {
            println!(
                "cargo:warning=Could not read clang directory {:?}: {}",
                toolchain_base, e
            );
            return;
        }
    };

    let clang_dir = match clang_version_dir {
        Some(dir) => dir,
        None => {
            println!(
                "cargo:warning=No clang version directory found in {:?}",
                toolchain_base
            );
            return;
        }
    };

    // Build the path to the darwin lib directory
    let darwin_lib_dir = clang_dir.join("lib").join("darwin");
    let clang_rt_lib = darwin_lib_dir.join("libclang_rt.osx.a");

    if !clang_rt_lib.exists() {
        println!(
            "cargo:warning=clang runtime library not found at {:?}",
            clang_rt_lib
        );
        return;
    }

    // Emit linker directives
    println!("cargo:rustc-link-search=native={}", darwin_lib_dir.display());
    println!("cargo:rustc-link-lib=static=clang_rt.osx");
    println!(
        "cargo:warning=Linked clang runtime from {:?}",
        darwin_lib_dir
    );
}

/// Copy ONNX Runtime DLLs to the binaries directory on Windows.
///
/// The ort-sys crate downloads ONNX Runtime binaries during build, but they need
/// to be bundled with the application for it to run on target machines.
/// This function finds the downloaded DLLs and copies them to src-tauri/binaries/
/// where Tauri's bundle configuration will pick them up.
///
/// Search order:
/// 1. Already in binaries/ directory (from previous build)
/// 2. ORT_DYLIB_PATH environment variable (ort 2.0 runtime path)
/// 3. ORT_LIB_LOCATION environment variable (legacy/manual override)
/// 4. Pre-installed: %LOCALAPPDATA%\Programs\onnxruntime\ (from requirements script)
/// 5. ort-sys 2.0 global cache: %LOCALAPPDATA%\ort\
/// 6. Legacy: target/*/build/ort-sys-*/out/
///
/// NOTE: GPU EMBEDDING DISABLED - This function is currently unused. To re-enable,
/// uncomment the call site in main() and the ort dependencies in Cargo.toml.
#[cfg(target_os = "windows")]
#[allow(dead_code)]
fn copy_onnx_runtime_dlls(manifest_path: &Path) {
    let binaries_dir = manifest_path.join("binaries");
    
    // Create binaries directory if it doesn't exist
    if !binaries_dir.exists() {
        if let Err(e) = fs::create_dir_all(&binaries_dir) {
            println!("cargo:warning=Failed to create binaries directory: {}", e);
            return;
        }
    }
    
    // 0. Check if DLLs are already in binaries/ (from previous build)
    let existing_dll = binaries_dir.join("onnxruntime.dll");
    if existing_dll.exists() {
        println!("cargo:warning=ONNX Runtime DLLs already present in binaries/");
        return;
    }
    
    // 1. Check ORT_DYLIB_PATH (ort 2.0 uses this at runtime)
    if let Ok(ort_dylib_path) = env::var("ORT_DYLIB_PATH") {
        let dylib_path = Path::new(&ort_dylib_path);
        // ORT_DYLIB_PATH points to the DLL file itself, get the parent directory
        if let Some(dll_dir) = dylib_path.parent() {
            if copy_dlls_from_dir(dll_dir, &binaries_dir) {
                println!("cargo:warning=Copied ONNX Runtime DLLs from ORT_DYLIB_PATH");
                return;
            }
        }
    }
    
    // 2. Check ORT_LIB_LOCATION (legacy/manual override)
    if let Ok(ort_lib_dir) = env::var("ORT_LIB_LOCATION") {
        if copy_dlls_from_dir(Path::new(&ort_lib_dir), &binaries_dir) {
            println!("cargo:warning=Copied ONNX Runtime DLLs from ORT_LIB_LOCATION");
            return;
        }
    }
    
    // 3. Check pre-installed location: %LOCALAPPDATA%\Programs\onnxruntime\
    // This is where windows-requirements.ps1 installs ONNX Runtime
    if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
        let programs_dir = Path::new(&local_app_data)
            .join("Programs")
            .join("onnxruntime");
        if programs_dir.exists() {
            if copy_dlls_from_dir(&programs_dir, &binaries_dir) {
                println!(
                    "cargo:warning=Copied ONNX Runtime DLLs from Programs: {:?}",
                    programs_dir
                );
                return;
            }
        }
    }
    
    // 5. Check ort-sys 2.0 global cache: %LOCALAPPDATA%\ort\
    if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
        let ort_cache_dir = Path::new(&local_app_data).join("ort");
        if let Some(dll_dir) = find_onnx_dlls_recursive(&ort_cache_dir) {
            if copy_dlls_from_dir(&dll_dir, &binaries_dir) {
                println!(
                    "cargo:warning=Copied ONNX Runtime DLLs from ort cache: {:?}",
                    dll_dir
                );
                return;
            }
        }
    }
    
    // 6. Legacy: Search in the target build directory for ort-sys output
    let target_dir = manifest_path.join("target");
    let profiles = ["release", "debug"];
    
    for profile in &profiles {
        let build_dir = target_dir.join(profile).join("build");
        if !build_dir.exists() {
            continue;
        }
        
        // Look for ort-sys-* directories
        if let Ok(entries) = fs::read_dir(&build_dir) {
            for entry in entries.filter_map(|e| e.ok()) {
                let dir_name = entry.file_name();
                let dir_name_str = dir_name.to_string_lossy();
                
                if dir_name_str.starts_with("ort-sys-") {
                    let out_dir = entry.path().join("out");
                    
                    // Search recursively for DLLs
                    if let Some(dll_dir) = find_onnx_dlls_recursive(&out_dir) {
                        if copy_dlls_from_dir(&dll_dir, &binaries_dir) {
                            println!(
                                "cargo:warning=Copied ONNX Runtime DLLs from target build: {:?}",
                                dll_dir
                            );
                            return;
                        }
                    }
                }
            }
        }
    }
    
    // If we get here on a fresh build, ort-sys may not have downloaded yet.
    // The DLLs will be available after ort-sys runs its build.rs.
    // This is expected on first build - the runtime will find them via ORT_DYLIB_PATH.
    println!("cargo:warning=ONNX Runtime DLLs not found for bundling.");
    println!("cargo:warning=After first successful build, run 'cargo build' again to bundle DLLs.");
    println!("cargo:warning=Or set ORT_DYLIB_PATH to the onnxruntime.dll location.");
}

/// Recursively search for a directory containing ONNX Runtime DLLs
/// NOTE: GPU EMBEDDING DISABLED - This function is currently unused.
#[cfg(target_os = "windows")]
#[allow(dead_code)]
fn find_onnx_dlls_recursive(dir: &Path) -> Option<std::path::PathBuf> {
    if !dir.exists() {
        return None;
    }
    
    // Check if this directory contains onnxruntime*.dll
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.filter_map(|e| e.ok()) {
            let file_name = entry.file_name();
            let file_name_str = file_name.to_string_lossy();
            
            if file_name_str.starts_with("onnxruntime") && file_name_str.ends_with(".dll") {
                return Some(dir.to_path_buf());
            }
            
            // Recurse into subdirectories
            if entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false) {
                if let Some(found) = find_onnx_dlls_recursive(&entry.path()) {
                    return Some(found);
                }
            }
        }
    }
    
    None
}

/// Copy the `foundry-local-sdk` native runtime libraries into `src-tauri/foundry-libs/`
/// so the Tauri bundler can include them in packaged builds.
///
/// The SDK's own build.rs downloads these from NuGet into its `OUT_DIR`
/// (`target/<profile>/build/foundry-local-sdk-<hash>/out/`) and loads them at runtime via
/// libloading. That OUT_DIR only exists on the build machine, so a distributed
/// `.app`/`.dmg`/installer would otherwise fail to load the runtime at startup. We stage
/// the libs into a stable directory referenced by the per-platform Tauri config:
///   - macOS:         `bundle.macOS.frameworks` -> Contents/Frameworks/ (gets code-signed)
///   - Windows/Linux: `bundle.resources`        -> alongside the bundled resources
///
/// The runtime resolver (`model_gateway_actor::foundry_library_dir`) then points the SDK's
/// `FoundryLocalConfig::library_path` at whichever bundled location actually holds the libs.
///
/// Best-effort: if the SDK's libs aren't extracted yet (its build script may not have run
/// before ours on a fully clean build), this warns and returns; a second build copies them.
/// This mirrors the (currently disabled) `copy_onnx_runtime_dlls` pattern above.
fn copy_foundry_native_libs(manifest_path: &Path) {
    // Platform-specific native library file names produced by the SDK build.rs.
    // Core has NO `lib` prefix on any platform; ORT/GenAI use the platform prefix.
    let (prefix, ext) = if cfg!(target_os = "windows") {
        ("", "dll")
    } else if cfg!(target_os = "macos") {
        ("lib", "dylib")
    } else {
        ("lib", "so")
    };
    let core = format!("Microsoft.AI.Foundry.Local.Core.{ext}");
    let wanted = [
        core.clone(),
        format!("{prefix}onnxruntime.{ext}"),
        format!("{prefix}onnxruntime-genai.{ext}"),
        // The CUDA and WebGPU execution providers (downloaded at run time) load this next
        // to onnxruntime. Without it the CUDA EP fails to register on Windows with
        // "onnxruntime_providers_cuda.dll depends on onnxruntime_providers_shared.dll which
        // is missing (Error 126)" and Foundry offers only CPU models. Skipped when absent.
        format!("{prefix}onnxruntime_providers_shared.{ext}"),
        // Windows ML runtime, present only in the `winml` build of the SDK (skipped otherwise).
        // Named without a platform prefix; other platforms never produce it.
        "Microsoft.Windows.AI.MachineLearning.dll".to_string(),
    ];

    let dest_dir = manifest_path.join("foundry-libs");
    if let Err(e) = fs::create_dir_all(&dest_dir) {
        println!("cargo:warning=Failed to create foundry-libs dir: {e}");
        return;
    }

    // Build the list of `build/` dirs to search for the SDK's extracted libs.
    let mut search_roots: Vec<PathBuf> = Vec::new();
    // Our own OUT_DIR is `.../target/<profile>/build/<pkg>-<hash>/out`; the SDK's libs are a
    // sibling under the same `build/` dir, so walk up two levels to reach it.
    if let Ok(out_dir) = env::var("OUT_DIR") {
        if let Some(build_dir) = Path::new(&out_dir).ancestors().nth(2) {
            search_roots.push(build_dir.to_path_buf());
        }
    }
    // Also probe both profiles under the workspace target, in case a previous dev build
    // (`cargo run`) extracted the libs under a different profile than the current bundle.
    if let Some(target) = manifest_path.parent().map(|p| p.join("target")) {
        for profile in ["release", "debug"] {
            search_roots.push(target.join(profile).join("build"));
        }
    }

    let src_dir = match find_foundry_out_dir(&search_roots, &core) {
        Some(d) => d,
        None => {
            println!(
                "cargo:warning=foundry-local-sdk native libs not found yet (looked for {core}). \
                 Packaged build will be incomplete until extracted; re-run the build."
            );
            return;
        }
    };
    println!("cargo:rerun-if-changed={}", src_dir.join(&core).display());

    for name in &wanted {
        let src = src_dir.join(name);
        if !src.exists() {
            // ORT/GenAI naming can vary slightly per platform/feature; skip what isn't present.
            continue;
        }
        let dest = dest_dir.join(name);
        // Skip the (large) copy when the destination is already up to date by size.
        let up_to_date = fs::metadata(&dest)
            .ok()
            .zip(fs::metadata(&src).ok())
            .map(|(d, s)| d.len() == s.len())
            .unwrap_or(false);
        if up_to_date {
            continue;
        }
        match fs::copy(&src, &dest) {
            Ok(_) => println!("cargo:warning=Bundled foundry native lib: {name}"),
            Err(e) => println!("cargo:warning=Failed to copy {name}: {e}"),
        }
    }
}

/// Stage `windows-redist/vc_redist.x64.exe` (bundled as `redist/` by tauri.windows.conf.json and
/// run by `windows/hooks.nsh`). Done here, in the no-credentials compile step, so the download
/// and its hash/signature checks (scripts/ci/fetch-vcredist.ps1) happen before any signing secret
/// is in the environment. Local builds only stage when asked (PLUGABLE_STAGE_VCREDIST=1) so a
/// developer build never needs the network; PLUGABLE_REQUIRE_VCREDIST=1 or a tag build
/// (GITHUB_REF=refs/tags/...) turns a staging failure into a build failure, because a release
/// without the runtime is the bug this exists to prevent.
fn stage_vcredist(manifest_path: &Path, project_root: &Path) {
    if !cfg!(windows) {
        return;
    }
    println!("cargo:rerun-if-changed=../scripts/ci/vcredist.pin.json");
    println!("cargo:rerun-if-changed=../scripts/ci/fetch-vcredist.ps1");
    println!("cargo:rerun-if-env-changed=PLUGABLE_STAGE_VCREDIST");
    println!("cargo:rerun-if-env-changed=PLUGABLE_REQUIRE_VCREDIST");
    println!("cargo:rerun-if-env-changed=PLUGABLE_SKIP_VCREDIST");

    let dir = manifest_path.join("windows-redist");
    let _ = fs::create_dir_all(&dir); // the resource glob needs the directory to exist
    if env::var_os("PLUGABLE_SKIP_VCREDIST").is_some() {
        return;
    }
    let on_ci = env::var_os("CI").is_some();
    let asked = env::var("PLUGABLE_STAGE_VCREDIST").map(|v| v == "1").unwrap_or(false);
    let required = env::var("PLUGABLE_REQUIRE_VCREDIST").map(|v| v == "1").unwrap_or(false)
        || env::var("GITHUB_REF").map(|r| r.starts_with("refs/tags/")).unwrap_or(false);
    let staged = dir.join("vc_redist.x64.exe");
    if !(on_ci || asked) {
        if !staged.exists() {
            println!(
                "cargo:warning=vc_redist.x64.exe not staged (local build). The installer will not \
                 carry the VC++ runtime; set PLUGABLE_STAGE_VCREDIST=1 to stage it."
            );
        }
        return;
    }

    let ok = run_staging_script(project_root, "fetch-vcredist.ps1", &dir);
    if !ok || !staged.exists() {
        let msg = "could not stage vc_redist.x64.exe (see scripts/ci/fetch-vcredist.ps1; \
                   the pin in scripts/ci/vcredist.pin.json may still be a TODO)";
        if required {
            panic!("{msg}");
        }
        println!("cargo:warning={msg}; the installer will not carry the VC++ runtime");
    }
}

/// Run one of the scripts/ci staging scripts with whichever PowerShell is installed.
fn run_staging_script(project_root: &Path, name: &str, out_dir: &Path) -> bool {
    let script = project_root.join("scripts").join("ci").join(name);
    ["pwsh", "powershell"]
        .iter()
        .find_map(|shell| {
            Command::new(shell)
                .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
                .arg(&script)
                .arg("-OutDir")
                .arg(out_dir)
                .status()
                .ok() // this shell is not installed; try the next one
        })
        .is_some_and(|s| s.success())
}

/// Stage Google's database helper (`binaries/toolbox.exe`, 216 MB) for the Windows installer. The
/// release job signs everything in that folder, and Windows Smart App Control blocks the unsigned
/// original, so a release without it is a build failure. Like the redistributable, a local build
/// stages it only when asked (PLUGABLE_STAGE_TOOLBOX=1); the app then offers the download instead.
fn stage_toolbox(manifest_path: &Path, project_root: &Path) {
    if !cfg!(windows) {
        return;
    }
    println!("cargo:rerun-if-changed=../scripts/ci/toolbox.pin.json");
    println!("cargo:rerun-if-changed=../scripts/ci/fetch-toolbox.ps1");
    println!("cargo:rerun-if-env-changed=PLUGABLE_STAGE_TOOLBOX");
    let asked = env::var("PLUGABLE_STAGE_TOOLBOX").is_ok_and(|v| v == "1");
    if env::var_os("CI").is_none() && !asked {
        return;
    }
    let dir = manifest_path.join("binaries");
    if !run_staging_script(project_root, "fetch-toolbox.ps1", &dir) || !dir.join("toolbox.exe").exists() {
        panic!("could not stage toolbox.exe (see scripts/ci/fetch-toolbox.ps1)");
    }
}

/// Find the `foundry-local-sdk-<hash>/out` directory that actually contains the extracted
/// native core library, searching the given `build/` roots and returning the newest match.
fn find_foundry_out_dir(roots: &[PathBuf], core_lib: &str) -> Option<PathBuf> {
    let mut newest: Option<(std::time::SystemTime, PathBuf)> = None;
    for root in roots {
        let entries = match fs::read_dir(root) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            if !entry
                .file_name()
                .to_string_lossy()
                .starts_with("foundry-local-sdk-")
            {
                continue;
            }
            let out = entry.path().join("out");
            if let Ok(meta) = fs::metadata(out.join(core_lib)) {
                let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
                if newest.as_ref().map(|(t, _)| mtime > *t).unwrap_or(true) {
                    newest = Some((mtime, out));
                }
            }
        }
    }
    newest.map(|(_, p)| p)
}

/// Copy all DLL files from source directory to destination
/// NOTE: GPU EMBEDDING DISABLED - This function is currently unused.
#[cfg(target_os = "windows")]
#[allow(dead_code)]
fn copy_dlls_from_dir(src_dir: &Path, dest_dir: &Path) -> bool {
    if !src_dir.exists() {
        return false;
    }
    
    let mut copied_any = false;
    
    if let Ok(entries) = fs::read_dir(src_dir) {
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            if path.extension().map(|e| e == "dll").unwrap_or(false) {
                let file_name = entry.file_name();
                let dest_path = dest_dir.join(&file_name);
                
                if let Err(e) = fs::copy(&path, &dest_path) {
                    println!(
                        "cargo:warning=Failed to copy {:?} to {:?}: {}",
                        path, dest_path, e
                    );
                } else {
                    println!("cargo:warning=Copied {:?} to binaries/", file_name);
                    copied_any = true;
                }
            }
        }
    }
    
    copied_any
}
