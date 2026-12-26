//! Gives the installer its icon and name, and tells Windows it needs no administrator.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../assets/teal.ico");
    let mut resource = winresource::WindowsResource::new();
    resource.set_icon("../assets/teal.ico");
    resource.set("ProductName", "Teal");
    resource.set("FileDescription", "Teal setup");
    resource.set_manifest(
        r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
<trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges>
<requestedExecutionLevel level="asInvoker" uiAccess="false"/>
</requestedPrivileges></security></trustInfo>
</assembly>"#,
    );
    resource.compile().expect("could not add the icon");
}
