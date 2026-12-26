//! The app icon, drawn in code: an arrow that goes down to a waterline.

use super::theme::{PANEL, TEAL};
use eframe::egui::{Color32, IconData};
use std::sync::{Arc, LazyLock};

fn color(x: f32, y: f32) -> Option<Color32> {
    // Everything is measured on a square from 0 to 1.
    let corner = 0.22;
    let (dx, dy) = (
        (corner - x.min(1.0 - x)).max(0.0),
        (corner - y.min(1.0 - y)).max(0.0),
    );
    if dx.hypot(dy) > corner {
        return None;
    }
    let off = (x - 0.5).abs();
    let shaft = off < 0.065 && (0.17..0.5).contains(&y);
    let head = (0.40..0.63).contains(&y) && off < 0.63 - y;
    let water = (0.72..0.82).contains(&y) && off < 0.29;
    Some(if shaft || head || water { TEAL } else { PANEL })
}

/// For window title bars and the taskbar.
pub fn data() -> Arc<IconData> {
    static DATA: LazyLock<Arc<IconData>> = LazyLock::new(|| {
        Arc::new(IconData {
            rgba: rgba(64),
            width: 64,
            height: 64,
        })
    });
    DATA.clone()
}

/// Pixels as red, green, blue and opacity, without premultiplying.
pub fn rgba(size: u32) -> Vec<u8> {
    const N: u32 = 6;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let (mut sum, mut hits) = ([0u32; 3], 0);
            for i in 0..N * N {
                let at = |p: u32, s: u32| (p as f32 + (s as f32 + 0.5) / N as f32) / size as f32;
                if let Some(c) = color(at(x, i % N), at(y, i / N)) {
                    hits += 1;
                    for (total, v) in sum.iter_mut().zip([c.r(), c.g(), c.b()]) {
                        *total += u32::from(v);
                    }
                }
            }
            out.extend(sum.map(|v| (v / hits.max(1)) as u8));
            out.push((hits * 255 / (N * N)) as u8);
        }
    }
    out
}
