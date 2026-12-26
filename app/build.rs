//! Embeds the Record Labs application icon into `rl-core-cli.exe` on Windows builds.

fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=../assets/icons/record-labs-icon.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../assets/icons/record-labs-icon.ico");
        if let Err(err) = res.compile() {
            println!("cargo:warning=winresource skipped for rl-core-cli: {err}");
        }
    }
}
