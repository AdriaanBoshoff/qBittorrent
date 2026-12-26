//! The files of Teal, compressed and added to the end of the installer.
//!
//! Without them the same program is the uninstaller.

use anyhow::{Context, Result, bail, ensure};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use std::{
    fs::File,
    io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
};

const MARK: &[u8; 8] = b"TEALSET1";
const DAMAGED: &str = "This installer is damaged. Download it again.";

pub struct Payload {
    input: GzDecoder<BufReader<std::io::Take<File>>>,
    pub version: String,
    /// Size of all files together.
    pub size: u64,
}

/// Only plain names below the folder, never a way out of it.
pub fn safe(name: &str) -> bool {
    !name.is_empty()
        && !name.contains(':')
        && Path::new(name)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

fn write_text(out: &mut impl Write, text: &str) -> Result<()> {
    out.write_all(&u32::try_from(text.len())?.to_le_bytes())?;
    Ok(out.write_all(text.as_bytes())?)
}

fn read_text(input: &mut impl Read) -> Result<String> {
    let mut len = [0; 4];
    input.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    ensure!(len <= 1024, "a name is too long");
    let mut text = vec![0; len];
    input.read_exact(&mut text)?;
    Ok(String::from_utf8(text)?)
}

fn read_number(input: &mut impl Read) -> Result<u64> {
    let mut number = [0; 8];
    input.read_exact(&mut number)?;
    Ok(u64::from_le_bytes(number))
}

fn list(root: &Path, folder: &Path, files: &mut Vec<(String, PathBuf, u64)>) -> Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            list(root, &path, files)?;
        } else {
            let name = path.strip_prefix(root)?.to_str().context("odd file name")?;
            files.push((name.to_owned(), path.clone(), entry.metadata()?.len()));
        }
    }
    Ok(())
}

/// Writes `program` followed by everything in `folder`.
pub fn pack(program: &Path, folder: &Path, version: &str, out: &Path) -> Result<()> {
    let mut files = Vec::new();
    list(folder, folder, &mut files)?;
    files.sort();
    let mut out = BufWriter::new(File::create(out)?);
    let start = std::io::copy(&mut File::open(program)?, &mut out)?;
    let mut gz = GzEncoder::new(out, Compression::best());
    write_text(&mut gz, version)?;
    gz.write_all(&files.iter().map(|f| f.2).sum::<u64>().to_le_bytes())?;
    for (name, path, size) in &files {
        write_text(&mut gz, name)?;
        gz.write_all(&size.to_le_bytes())?;
        let copied = std::io::copy(&mut File::open(path)?, &mut gz)?;
        ensure!(copied == *size, "{name} changed while it was read");
    }
    write_text(&mut gz, "")?;
    let mut out = gz.finish()?;
    let end = out.stream_position()?;
    out.write_all(&(end - start).to_le_bytes())?;
    out.write_all(MARK)?;
    Ok(out.flush()?)
}

impl Payload {
    /// Gives nothing when no files were added to this program.
    pub fn open(program: &Path) -> Result<Option<Self>> {
        let mut file = File::open(program)?;
        let end = file.metadata()?.len();
        if end < 16 {
            return Ok(None);
        }
        file.seek(SeekFrom::End(-16))?;
        let len = read_number(&mut file)?;
        let mut mark = [0; 8];
        file.read_exact(&mut mark)?;
        if &mark != MARK {
            return Ok(None);
        }
        let start = (end - 16).checked_sub(len).context(DAMAGED)?;
        file.seek(SeekFrom::Start(start))?;
        let mut input = GzDecoder::new(BufReader::new(file.take(len)));
        let version = read_text(&mut input).context(DAMAGED)?;
        let size = read_number(&mut input).context(DAMAGED)?;
        Ok(Some(Self {
            input,
            version,
            size,
        }))
    }

    /// Unpacks into `folder` and gives the names of the files. The checksum at the end
    /// covers everything, so nothing may be used before this returns.
    pub fn unpack(mut self, folder: &Path, progress: &dyn Fn(f32)) -> Result<Vec<String>> {
        let (mut names, mut done) = (Vec::new(), 0u64);
        let mut buffer = vec![0; 256 << 10];
        loop {
            let name = read_text(&mut self.input).context(DAMAGED)?;
            if name.is_empty() {
                break;
            }
            if !safe(&name) {
                bail!(DAMAGED);
            }
            let mut left = read_number(&mut self.input).context(DAMAGED)?;
            let path = folder.join(&name);
            let could_not = || format!("Could not write {}", path.display());
            std::fs::create_dir_all(path.parent().unwrap()).with_context(could_not)?;
            let mut file = File::create(&path).with_context(could_not)?;
            while left > 0 {
                let room = left.min(buffer.len() as u64) as usize;
                self.input
                    .read_exact(&mut buffer[..room])
                    .context(DAMAGED)?;
                file.write_all(&buffer[..room]).with_context(could_not)?;
                left -= room as u64;
                done += room as u64;
                progress((done as f64 / self.size.max(1) as f64) as f32);
            }
            names.push(name);
        }
        // Reading past the end makes the checksum count.
        let rest = std::io::copy(&mut self.input, &mut std::io::sink()).context(DAMAGED)?;
        ensure!(rest == 0 && done == self.size, DAMAGED);
        Ok(names)
    }
}
