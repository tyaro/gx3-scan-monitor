use std::path::Path;

fn main() {
    let inputs = Path::new("../../private-regressions");
    println!("cargo:rerun-if-changed=../private_inputs.rs");
    println!("cargo:rustc-check-cfg=cfg(gx3sim_private_regressions)");
    if inputs.is_dir() {
        println!("cargo:rerun-if-changed={}", inputs.display());
        println!("cargo:rustc-cfg=gx3sim_private_regressions");
    }
}
