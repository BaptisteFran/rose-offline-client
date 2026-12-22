use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

const RMLUI_REV: &str = "2230d1a6e8e0848ed87a5761e2a5160b2a175ba4";

fn run(command: &mut Command) {
    let status = command
        .status()
        .unwrap_or_else(|e| panic!("could not run {command:?}: {e}"));
    assert!(status.success(), "{command:?} failed: {status}");
}

fn git(source: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(args)
        .env("GIT_NO_LAZY_FETCH", "1")
        .current_dir(source)
        .output()
        .expect("Git is required to verify the local RmlUi checkout");
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn main() {
    for key in [
        "RMLUI_SOURCE_DIR",
        "CMAKE_GENERATOR",
        "CMAKE_TOOLCHAIN_FILE",
        "CMAKE_BUILD_PARALLEL_LEVEL",
        "CMAKE_PREFIX_PATH",
        "CC",
        "CXX",
        "Freetype_ROOT",
        "FREETYPE_DIR",
        "PKG_CONFIG_PATH",
        "PKG_CONFIG_LIBDIR",
        "PKG_CONFIG_SYSROOT_DIR",
        "SDKROOT",
        "MACOSX_DEPLOYMENT_TARGET",
    ] {
        println!("cargo:rerun-if-env-changed={key}");
    }
    println!("cargo:rerun-if-changed=native");
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap();
    let toolchain = env::var_os("CMAKE_TOOLCHAIN_FILE").map(PathBuf::from);
    if env::var("HOST") != env::var("TARGET") {
        assert!(
            matches!(target_os.as_str(), "linux" | "macos")
                && toolchain.as_ref().is_some_and(|path| path.is_absolute() && path.is_file()),
            "cross-building RmlUi requires CMAKE_TOOLCHAIN_FILE pointing to an absolute CMake toolchain file for the target"
        );
    }
    let (runtime, shared_extension) = match target_os.as_str() {
        "macos" => ("c++", "dylib"),
        "linux" => ("stdc++", "so"),
        _ => panic!("rose-rmlui requires macOS or Linux"),
    };

    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let source = env::var_os("RMLUI_SOURCE_DIR").map_or_else(
        || manifest.join("../target/rose-rmlui/rmlui-6.2"),
        PathBuf::from,
    );
    let missing = || {
        panic!(
            "RmlUi checkout not found at {}. Run `sh scripts/prepare-rmlui.sh` from rose-rmlui \
             or set RMLUI_SOURCE_DIR to an existing Git checkout of {RMLUI_REV}. Cargo never fetches RmlUi.",
            source.display()
        )
    };
    if !source.join(".git").exists() || !source.join("CMakeLists.txt").is_file() {
        missing();
    }
    let source = source.canonicalize().unwrap();
    assert_eq!(
        git(&source, &["rev-parse", "HEAD"]).as_deref(),
        Some(RMLUI_REV),
        "{} must be checked out at RmlUi 6.2 ({RMLUI_REV})",
        source.display()
    );
    assert!(
        git(
            &source,
            &[
                "--no-optional-locks",
                "diff",
                "--quiet",
                "--no-ext-diff",
                "HEAD",
                "--"
            ]
        )
        .is_some(),
        "{} has modified tracked files; use a clean RmlUi checkout",
        source.display()
    );
    // Watch the inputs that affect the build, not the whole Git object store or samples.
    for rel in [
        "CMakeLists.txt",
        "CMake",
        "Include",
        "Source",
        "LICENSE.txt",
        "Samples/assets/LatoLatin-Regular.ttf",
    ] {
        let path = source.join(rel);
        if path.exists() {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
    // Ask Git for the actual HEAD and its ref, including when source is a worktree.
    let branch = git(&source, &["symbolic-ref", "-q", "HEAD"]);
    for name in ["HEAD", "packed-refs"].into_iter().chain(branch.as_deref()) {
        if let Some(path) = git(&source, &["rev-parse", "--git-path", name]) {
            let path = source.join(path);
            if path.is_file() {
                println!("cargo:rerun-if-changed={}", path.display());
            }
        }
    }

    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("native");
    let mut source_arg = std::ffi::OsString::from("-DROSE_RMLUI_SOURCE_DIR:PATH=");
    source_arg.push(&source);
    // RmlUi is always optimized, including when the Rust wrapper is built in Cargo dev mode.
    let mut configure = Command::new("cmake");
    configure
        .arg("-S")
        .arg(manifest.join("native"))
        .arg("-B")
        .arg(&out)
        .arg(source_arg)
        .arg("-DCMAKE_BUILD_TYPE=Release");
    if let Some(toolchain) = toolchain {
        let toolchain = toolchain.canonicalize().expect("CMake toolchain file");
        println!("cargo:rerun-if-changed={}", toolchain.display());
        let mut arg = std::ffi::OsString::from("-DCMAKE_TOOLCHAIN_FILE:FILEPATH=");
        arg.push(toolchain);
        configure.arg(arg);
    }
    run(&mut configure);
    let links = fs::read_to_string(out.join("link-Release.txt")).unwrap();
    let mut links = links.lines();
    let archive_dir = links.next().unwrap();
    let freetype = Path::new(links.next().unwrap());
    let freetype_link = match freetype.extension().and_then(|ext| ext.to_str()) {
        Some("a") if target_os == "macos" => {
            println!("cargo:rerun-if-changed={}", freetype.display());
            "static"
        }
        Some(extension) if extension == shared_extension => "dylib",
        _ => panic!(
            "install shared FreeType, or select a self-contained static FreeType archive on macOS; CMake selected {}",
            freetype.display()
        ),
    };

    let mut build = Command::new("cmake");
    build
        .arg("--build")
        .arg(&out)
        .args(["--config", "Release", "--target", "rose_rmlui_bridge"]);
    if env::var_os("CMAKE_BUILD_PARALLEL_LEVEL").is_none() {
        build.args(["--parallel", &env::var("NUM_JOBS").unwrap()]);
    }
    run(&mut build);

    println!("cargo:rustc-link-search=native={archive_dir}");
    println!(
        "cargo:rustc-link-search=native={}",
        freetype.parent().unwrap().display()
    );
    println!("cargo:rustc-link-lib=static=rose_rmlui_bridge");
    println!("cargo:rustc-link-lib=static=rmlui");
    println!("cargo:rustc-link-lib={freetype_link}=freetype");
    println!("cargo:rustc-link-lib=dylib={runtime}");
    println!(
        "cargo:rustc-env=ROSE_RMLUI_LICENSE={}",
        source.join("LICENSE.txt").display()
    );
    println!(
        "cargo:rustc-env=ROSE_RMLUI_TEST_FONT={}",
        source
            .join("Samples/assets/LatoLatin-Regular.ttf")
            .display()
    );
}
