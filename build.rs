use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=design/assets/auvela-wallpaper.ico");

    let Ok(out_dir_str) = env::var("OUT_DIR") else {
        return;
    };
    let out_dir = PathBuf::from(out_dir_str);
    let res_file = out_dir.join("app.res");
    let Some(res_str) = res_file.to_str() else {
        return;
    };

    let status = Command::new("rc.exe")
        .args(["/nologo", "/fo", res_str, "app.rc"])
        .status();

    if let Ok(s) = status {
        if s.success() && res_file.exists() {
            println!("cargo:rustc-link-arg-bins={}", res_file.display());
        }
    }
}
