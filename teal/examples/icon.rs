//! Writes the icon of the program file again after `src/ui/icon.rs` changed.
//! Run with: cargo run --example icon

use image::{ImageEncoder, codecs::png::PngEncoder};
use teal::ui::icon;

fn main() {
    let sizes = [16u32, 24, 32, 48, 64, 128, 256];
    let pictures = sizes.map(|size| {
        let mut png = Vec::new();
        PngEncoder::new(&mut png)
            .write_image(
                &icon::rgba(size),
                size,
                size,
                image::ColorType::Rgba8.into(),
            )
            .unwrap();
        png
    });
    let mut ico = vec![0, 0, 1, 0, sizes.len() as u8, 0];
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (size, png) in sizes.iter().zip(&pictures) {
        // 256 is written as 0.
        ico.extend([*size as u8, *size as u8, 0, 0, 1, 0, 32, 0]);
        ico.extend((png.len() as u32).to_le_bytes());
        ico.extend(offset.to_le_bytes());
        offset += png.len() as u32;
    }
    pictures.iter().for_each(|png| ico.extend(png));
    std::fs::write("assets/teal.ico", ico).unwrap();
}
