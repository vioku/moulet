fn main() -> Result<(), Box<dyn std::error::Error>> {
    slint_build::compile("ui/main.slint")?;
    println!("cargo:rerun-if-changed=ui");
    println!("cargo:rerun-if-changed=assets");

    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/moulet.ico");
        res.set("ProductName", "Moulet");
        res.set("FileDescription", "Moulet");
        res.set("CompanyName", "Vioku");
        res.set("LegalCopyright", "Copyright © 2026 Vioku");
        res.set("OriginalFilename", "moulet.exe");
        res.set("InternalName", "moulet");
        res.compile()?;
    }

    Ok(())
}
