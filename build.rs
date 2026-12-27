use std::{env, path::Path, process::Command};

// 用工具链自带的 windres 嵌入图标与清单，避免引入第三方构建依赖。
fn main() {
    println!("cargo:rerun-if-changed=res");
    let out = Path::new(&env::var("OUT_DIR").unwrap()).join("app.res.o");
    let status = Command::new("windres")
        .args(["-I", "res", "res/app.rc", "-O", "coff", "-o"])
        .arg(&out)
        .status()
        .expect("需要 windres（llvm-mingw\\bin 应在 PATH 中）");
    assert!(status.success(), "windres 编译资源失败");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}