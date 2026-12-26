//! Gives the Windows program its icon and name.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/teal.ico");
    let icon = std::path::Path::new("assets/teal.ico").exists();
    if icon && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("assets/teal.ico");
        resource.set("ProductName", "Teal");
        resource.set("FileDescription", "Teal");
        resource.compile().expect("could not add the icon");
    }
}
