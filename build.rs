use std::{env, io, path::PathBuf, process::Command};

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=assets/deck.ico");
    if env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return Ok(());
    }

    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon("assets/deck.ico")
        .set("ProductName", "Deck")
        .set("FileDescription", "Deck");
    let Some(target) = env::var_os("CARGO_ZIGBUILD_TARGET") else {
        return resource.compile();
    };

    // Zig provides `rc` instead of MinGW's `windres`.
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let rc = out.join("deck.rc");
    let obj = out.join("deck.obj");
    resource.write_resource_file(&rc)?;
    let compile = |zig: &str| {
        Command::new(zig)
            .args(["rc", "/:target"])
            .arg(&target)
            .arg("--")
            .arg(&rc)
            .arg(&obj)
            .status()
    };
    let status = compile("zig").or_else(|_| compile("python-zig"))?;
    if !status.success() {
        return Err(io::Error::other("Could not compile the Deck icon"));
    }
    println!("cargo:rustc-link-arg-bins={}", obj.display());
    Ok(())
}
