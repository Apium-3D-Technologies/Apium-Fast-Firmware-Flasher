use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=FFF_AVRDUDE_DIR");
    println!("cargo:rerun-if-env-changed=AFK_AVRDUDE_DIR");
    println!("cargo:rustc-check-cfg=cfg(fff_avrdude)");
    let Some(directory) = env::var_os("FFF_AVRDUDE_DIR")
        .or_else(|| env::var_os("AFK_AVRDUDE_DIR"))
        .map(PathBuf::from)
    else {
        return;
    };
    let executable = if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        "avrdude.exe"
    } else {
        "avrdude"
    };
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo provides OUT_DIR"));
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
