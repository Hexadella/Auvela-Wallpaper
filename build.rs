use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=design/assets/rust-wpp.ico");

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let res_file = out_dir.join("app.res");

    let status = Command::new("rc.exe")
        .args(["/nologo", "/fo", res_file.to_str().unwrap(), "app.rc"])
        .status();

    if let Ok(s) = status {
        if s.success() && res_file.exists() {
            println!("cargo:rustc-link-arg-bins={}", res_file.display());
        }
    }
}
