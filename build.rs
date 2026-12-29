//! Embeds the icon, version and manifest in the Windows executable.

fn main() {
    println!("cargo:rerun-if-changed=packaging/fetchpkg-gui.ico");
    println!("cargo:rerun-if-changed=packaging/fetchpkg-gui.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("packaging/fetchpkg-gui.ico")
            .set_manifest_file("packaging/fetchpkg-gui.manifest")
            .compile()
            .expect("could not compile the Windows resources");
    }
}
