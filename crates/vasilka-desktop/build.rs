use std::{env, ffi::OsString, path::PathBuf, process::Command};

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    println!("cargo:rerun-if-changed=assets/vasilka.ico");
    println!("cargo:rerun-if-changed=assets/vasilka.rc");
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory"));
    let (mut resource, artifact) = if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let host = env::var("HOST").expect("Cargo host");
        let arch = host.split('-').next().expect("Host architecture");
        let rc = find_msvc_tools::find_windows_sdk(arch)
            .and_then(|sdk| {
                sdk.path()
                    .map(|directory| directory.join("rc.exe"))
                    .find(|path| path.is_file())
            })
            .unwrap_or_else(|| PathBuf::from("rc.exe"));
        let artifact = output.join("vasilka-icon.res");
        let mut resource = Command::new(rc);
        resource.arg("/nologo").arg("/fo").arg(&artifact);
        (resource, artifact)
    } else {
        println!("cargo:rerun-if-env-changed=WINDRES");
        let artifact = output.join("vasilka-icon.o");
        let mut resource =
            Command::new(env::var_os("WINDRES").unwrap_or_else(|| OsString::from("windres")));
        resource.arg("-O").arg("coff").arg("-o").arg(&artifact);
        (resource, artifact)
    };
    let status = resource
        .current_dir("assets")
        .arg("vasilka.rc")
        .status()
        .expect("Run the Windows resource compiler");
    assert!(status.success(), "Compile the Vasilka executable icon");
    println!(
        "cargo:rustc-link-arg-bin=vasilka-desktop={}",
        artifact.display()
    );
}
