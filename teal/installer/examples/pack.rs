//! Adds the files of Teal to the installer. Used by package.ps1.

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [program, folder, version, out] = &args[..] else {
        anyhow::bail!("Use: pack <teal-setup.exe> <folder> <version> <out.exe>");
    };
    teal_setup::payload::pack(program.as_ref(), folder.as_ref(), version, out.as_ref())
}
