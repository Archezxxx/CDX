use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=assets/cdx.rc");
    println!("cargo:rerun-if-changed=assets/cdx.ico");
    println!("cargo:rerun-if-changed=assets/cdx.manifest");
    println!("cargo:rerun-if-env-changed=CDX_WINDRES");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let env = env::var("CARGO_CFG_TARGET_ENV").expect("target environment");
    let resource = if env == "msvc" {
        println!("cargo:rustc-link-arg-bin=CDX=/MANIFEST:NO");
        let output = out.join("cdx.res");
        let mut arg = std::ffi::OsString::from("/fo");
        arg.push(&output);
        let status = Command::new("rc.exe")
            .current_dir("assets")
            .arg(arg)
            .arg("cdx.rc")
            .status()
            .expect("Windows SDK rc.exe");
        assert!(status.success(), "Windows resource compilation failed");
        output
    } else {
        let output = out.join("cdx-resource.o");
        let status =
            Command::new(std::env::var_os("CDX_WINDRES").unwrap_or_else(|| "windres.exe".into()))
                .current_dir("assets")
                .args(["-i", "cdx.rc", "-O", "coff", "-o"])
                .arg(&output)
                .status()
                .expect("MinGW windres.exe");
        assert!(status.success(), "Windows resource compilation failed");
        output
    };
    println!("cargo:rustc-link-arg-bin=CDX={}", resource.display());
}
