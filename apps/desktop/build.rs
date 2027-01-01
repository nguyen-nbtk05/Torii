//! Desktop build script embedding the Windows application icon and version metadata.

use std::error::Error;

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=../../assets/icons/app-icon.ico");

    #[cfg(target_os = "windows")]
    {
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
            let mut res = winresource::WindowsResource::new();
            res.set_icon("../../assets/icons/app-icon.ico");
            res.set("ProductName", "Torii");
            res.set("FileDescription", "Torii SSH and Server Workspace");
            res.compile()?;
        }
    }

    Ok(())
}
