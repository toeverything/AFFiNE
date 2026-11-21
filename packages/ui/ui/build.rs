fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo::rustc-check-cfg=cfg(gles)");
    println!("cargo::rustc-check-cfg=cfg(gpui_leak_detection)");
    println!("cargo::rerun-if-env-changed=GPUI_LEAK_DETECTION");
    println!("cargo::rustc-check-cfg=cfg(wgpu_headless)");

    // Linux harness builds and Android render windows to offscreen `wgpu` textures.
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "android"
        || (target_os == "linux" && std::env::var_os("CARGO_FEATURE_HARNESS").is_some())
    {
        println!("cargo::rustc-cfg=wgpu_headless");
    }

    let requested_by_environment =
        std::env::var_os("GPUI_LEAK_DETECTION").is_some_and(|value| !value.is_empty());
    if requested_by_environment || std::env::var_os("CARGO_FEATURE_LEAK_DETECTION").is_some() {
        println!("cargo::rustc-cfg=gpui_leak_detection");
    }

    write_stripped_wgsl();

    #[cfg(target_os = "macos")]
    if matches!(
        std::env::var("CARGO_CFG_TARGET_OS").as_deref(),
        Ok("macos" | "ios")
    ) {
        apple_build::run();
    }
}

/// Write each WGSL shader to `OUT_DIR` without comments and indentation. Every
/// source line stays one line, so shader compiler errors keep their line numbers.
fn write_stripped_wgsl() {
    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    for name in [
        "shaders.wgsl",
        "shaders_storage.wgsl",
        "shaders_webgl.wgsl",
        "shaders_subpixel.wgsl",
    ] {
        if name == "shaders_webgl.wgsl"
            && !cfg!(feature = "web-webgl")
            && std::env::var("CARGO_CFG_TARGET_FAMILY").as_deref() == Ok("wasm")
        {
            continue;
        }
        let path = format!("src/platform/wgpu/{name}");
        println!("cargo:rerun-if-changed={path}");
        let source = std::fs::read_to_string(&path).expect("read WGSL shader");
        std::fs::write(out_dir.join(name), strip_wgsl(&source)).expect("write WGSL shader");
    }
}

/// Remove line comments, nested block comments, and the outer whitespace of
/// each line. A removed inline block comment leaves a space between tokens.
fn strip_wgsl(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut depth = 0usize;
    for line in source.lines() {
        let mut code = String::new();
        let mut rest = line;
        loop {
            let open = rest.find("/*");
            if depth > 0 {
                let close = rest.find("*/");
                match (open, close) {
                    (Some(o), Some(c)) if o < c => (depth, rest) = (depth + 1, &rest[o + 2..]),
                    (_, Some(c)) => (depth, rest) = (depth - 1, &rest[c + 2..]),
                    (Some(o), None) => (depth, rest) = (depth + 1, &rest[o + 2..]),
                    (None, None) => break,
                }
                if depth == 0 {
                    code.push(' ');
                }
                continue;
            }
            match (rest.find("//"), open) {
                (Some(l), o) if o.is_none_or(|o| l < o) => {
                    code.push_str(&rest[..l]);
                    break;
                }
                (_, Some(o)) => {
                    code.push_str(&rest[..o]);
                    (depth, rest) = (1, &rest[o + 2..]);
                }
                _ => {
                    code.push_str(rest);
                    break;
                }
            }
        }
        out.push_str(code.trim());
        out.push('\n');
    }
    out
}

#[cfg(target_os = "macos")]
#[path = "src/platform/apple/fast/rounded_clip_shader.rs"]
mod fast_rounded_clip_shader;

#[cfg(target_os = "macos")]
mod apple_build {
    #[cfg(not(feature = "runtime_shaders"))]
    use std::ffi::OsString;
    use std::{
        env,
        path::{Path, PathBuf},
    };

    use cbindgen::Config;

    use crate::fast_rounded_clip_shader;

    pub fn run() {
        let header_path = generate_shader_bindings();

        #[cfg(feature = "runtime_shaders")]
        emit_stitched_shaders(&header_path);
        #[cfg(not(feature = "runtime_shaders"))]
        compile_metal_shaders(&header_path);
    }

    fn generate_shader_bindings() -> PathBuf {
        let output_path = PathBuf::from(env::var("OUT_DIR").unwrap()).join("scene.h");
        let crate_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());

        let mut config = Config {
            include_guard: Some("SCENE_H".into()),
            language: cbindgen::Language::C,
            no_includes: true,
            ..Default::default()
        };
        config.export.include.extend([
            "Bounds".into(),
            "Corners".into(),
            "Edges".into(),
            "Size".into(),
            "Pixels".into(),
            "PointF".into(),
            "Hsla".into(),
            "ContentMask".into(),
            "Uniforms".into(),
            "AtlasTile".into(),
            "PathRasterizationInputIndex".into(),
            "PathInstance".into(),
            "ShadowInputIndex".into(),
            "Shadow".into(),
            "QuadInputIndex".into(),
            "Underline".into(),
            "UnderlineInputIndex".into(),
            "Quad".into(),
            "BorderStyle".into(),
            "SpriteInputIndex".into(),
            "MonochromeSprite".into(),
            "PolychromeSprite".into(),
            "PathSprite".into(),
            "SurfaceInputIndex".into(),
            "SurfaceBounds".into(),
            "TransformationMatrix".into(),
        ]);
        config.no_includes = true;
        config.enumeration.prefix_with_name = true;

        let mut builder = cbindgen::Builder::new();
        let src_paths = [
            crate_dir.join("src/scene.rs"),
            crate_dir.join("src/path.rs"),
            crate_dir.join("src/geometry.rs"),
            crate_dir.join("src/color.rs"),
            crate_dir.join("src/window.rs"),
            crate_dir.join("src/platform.rs"),
            crate_dir.join("src/platform/apple/metal_renderer.rs"),
        ];

        for src_path in &src_paths {
            println!("cargo:rerun-if-changed={}", src_path.display());
            builder = builder.with_src(src_path);
        }

        builder
            .with_config(config)
            .generate()
            .expect("Unable to generate Metal shader bindings")
            .write_to_file(&output_path);

        output_path
    }

    #[cfg(feature = "runtime_shaders")]
    fn emit_stitched_shaders(header_path: &Path) {
        let shader_path = Path::new("./src/platform/apple/shaders.metal");
        let header_contents = std::fs::read_to_string(header_path).unwrap();
        let shader_contents =
            fast_rounded_clip_shader::source(&std::fs::read_to_string(shader_path).unwrap());
        let stitched_contents = format!("{header_contents}\n{shader_contents}");
        let out_path = PathBuf::from(env::var("OUT_DIR").unwrap()).join("stitched_shaders.metal");
        std::fs::write(&out_path, stitched_contents).unwrap();
        println!("cargo:rerun-if-changed={}", shader_path.display());
    }

    #[cfg(not(feature = "runtime_shaders"))]
    fn compile_metal_shaders(header_path: &Path) {
        use std::process::{self, Command};

        println!("cargo:rerun-if-env-changed=SDKROOT");
        println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");

        let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_else(|_| "macos".to_string());
        let target_abi = env::var("CARGO_CFG_TARGET_ABI").unwrap_or_default();
        let (default_sdk, min_version_flag) = if target_os == "ios" {
            if target_abi == "sim" {
                ("iphonesimulator", "-miphonesimulator-version-min=16.5")
            } else {
                ("iphoneos", "-mios-version-min=16.5")
            }
        } else {
            ("macosx", "-mmacosx-version-min=12.0")
        };
        let sdk = env::var_os("SDKROOT").unwrap_or_else(|| OsString::from(default_sdk));
        let shader_path = "./src/platform/apple/shaders.metal";
        let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
        let air_output_path = out_dir.join("shaders.air");
        let metallib_output_path = out_dir.join("shaders.metallib");
        println!("cargo:rerun-if-changed={shader_path}");

        let staged_shader_path = out_dir.join("shaders.metal");
        fast_rounded_clip_shader::stage(shader_path, &staged_shader_path);

        let output = Command::new("xcrun")
            .current_dir(&out_dir)
            .arg("-sdk")
            .arg(&sdk)
            .args(["metal", "-gline-tables-only", min_version_flag, "-MO", "-c"])
            .arg(&staged_shader_path)
            .args(["-include", header_path.to_str().unwrap(), "-o"])
            .arg(&air_output_path)
            .output()
            .unwrap();

        if !output.status.success() {
            println!(
                "cargo::error=metal shader compilation failed:\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            process::exit(1);
        }

        let output = Command::new("xcrun")
            .current_dir(&out_dir)
            .arg("-sdk")
            .arg(&sdk)
            .arg("metallib")
            .arg(&air_output_path)
            .arg("-o")
            .arg(metallib_output_path)
            .output()
            .unwrap();

        if !output.status.success() {
            println!(
                "cargo::error=metallib compilation failed:\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            process::exit(1);
        }

        std::fs::remove_file(&air_output_path).unwrap();
    }
}
