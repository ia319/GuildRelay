fn main() {
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        use std::{env, path::PathBuf, process::Command};

        println!("cargo::rerun-if-changed=assets/guild-relay.rc");
        println!("cargo::rerun-if-changed=assets/guild-relay.ico");
        let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("guild-relay.res");
        let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
        let sdk = find_msvc_tools::find_windows_sdk(&arch);
        let compiler = sdk
            .as_ref()
            .and_then(|sdk| {
                sdk.path()
                    .map(|dir| dir.join("rc.exe"))
                    .find(|path| path.is_file())
            })
            .unwrap_or_else(|| PathBuf::from("rc.exe"));
        let status = Command::new(compiler)
            .args(["/nologo", "/fo"])
            .arg(&output)
            .arg("assets/guild-relay.rc")
            .status()
            .expect("Install the Windows SDK resource compiler (rc.exe)");
        assert!(status.success(), "Could not compile the GuildRelay icon");
        println!("cargo::rustc-link-arg-bin=guild-relay={}", output.display());
    }
}
