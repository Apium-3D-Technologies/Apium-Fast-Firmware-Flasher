use std::{env, fs, path::PathBuf};

fn main() {
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo provides OUT_DIR"));
    let windows = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    if windows {
        println!("cargo:rerun-if-env-changed=FFF_WINDOWS_DRIVER_DIR");
        println!("cargo:rerun-if-env-changed=FFF_REQUIRE_WINUSB_HELPER");
        let directory = env::var_os("FFF_WINDOWS_DRIVER_DIR").map(PathBuf::from);
        for name in [
            "cp210x.cab",
            "ch340.cab",
            "fff-winusb.cat",
            "fff-winusb.exe",
        ] {
            let data = directory
                .as_ref()
                .map(|directory| {
                    let path = directory.join(name);
                    println!("cargo:rerun-if-changed={}", path.display());
                    if path.exists() {
                        fs::read(&path).unwrap_or_else(|error| {
                            panic!("Could not read {}: {error}", path.display())
                        })
                    } else {
                        Vec::new()
                    }
                })
                .unwrap_or_default();
            if name == "fff-winusb.exe" && env::var_os("FFF_REQUIRE_WINUSB_HELPER").is_some() {
                assert!(
                    !data.is_empty(),
                    "Official Windows builds require the native WinUSB helper"
                );
            }
            fs::write(output.join(name), data).expect("Write embedded driver input");
        }
    }
    println!("cargo:rerun-if-env-changed=FFF_AVRDUDE_DIR");
    println!("cargo:rerun-if-env-changed=AFK_AVRDUDE_DIR");
    println!("cargo:rustc-check-cfg=cfg(fff_avrdude)");
    let Some(directory) = env::var_os("FFF_AVRDUDE_DIR")
        .or_else(|| env::var_os("AFK_AVRDUDE_DIR"))
        .map(PathBuf::from)
    else {
        return;
    };
    let executable = if windows { "avrdude.exe" } else { "avrdude" };
    for (name, destination) in [
        (executable, "avrdude.bin"),
        ("avrdude.conf", "avrdude.conf"),
    ] {
        let path = directory.join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        fs::copy(&path, output.join(destination))
            .unwrap_or_else(|error| panic!("Could not stage {}: {error}", path.display()));
    }
    println!("cargo:rustc-cfg=fff_avrdude");
}
