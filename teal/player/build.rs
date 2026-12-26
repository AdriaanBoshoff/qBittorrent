//! Names the player in the Windows volume mixer and task manager.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../assets/teal.ico");
    #[cfg(windows)]
    {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("../assets/teal.ico");
        resource.set("ProductName", "Teal");
        resource.set("FileDescription", "Teal player");
        resource.compile().expect("could not add the icon");
    }
}
