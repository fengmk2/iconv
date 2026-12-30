use std::{env, process::Command};

fn main() {
    napi_build::setup();
    println!("cargo:rerun-if-changed=scripts/tables.mjs");
    println!("cargo:rerun-if-changed=package.json");
    let status = Command::new("node")
        .arg("scripts/tables.mjs")
        .arg(env::var_os("OUT_DIR").unwrap())
        .status()
        .expect("Node.js is required to generate encoding tables");
    assert!(
        status.success(),
        "install the pinned dependencies with yarn install before building"
    );
}
