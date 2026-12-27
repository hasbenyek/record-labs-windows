fn main() {
    println!("cargo:rerun-if-changed=../assets/icons/record-labs-icon.ico");
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../assets/icons/record-labs-icon.ico");
        res.set("ProductName", "Record Labs");
        res.set("CompanyName", "Record Labs");
        res.set("FileDescription", "Record Labs - Pure Rust Music Player");
        res.set("FileVersion", "3.0.0.0");
        res.set("ProductVersion", "3.0.0.0");
        res.set("LegalCopyright", "Copyright (c) Record Labs");
        res.set("OriginalFilename", "record-labs.exe");
        res.set("InternalName", "record-labs");
        if let Err(err) = res.compile() {
            println!("cargo:warning=failed to embed Windows icon resource: {err}");
        }
    }
}
