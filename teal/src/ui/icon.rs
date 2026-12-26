//! The app icon, drawn in code: the head of a teal, the small duck with a stripe over its eye.

use super::theme::{PANEL, TEAL, TEXT};
use eframe::egui::{Color32, IconData};
use std::sync::{Arc, LazyLock};

type Point = (f32, f32);

/// Curves with two control points each. Everything is measured on a square from 0 to 100.
const HEAD: [[Point; 4]; 7] = [
    line((23.0, 100.0), (23.0, 52.0)),
    [(23.0, 52.0), (23.0, 32.0), (35.0, 20.0), (50.0, 20.0)],
    [(50.0, 20.0), (63.0, 20.0), (71.0, 28.0), (73.0, 40.0)],
    [(87.0, 46.0), (91.0, 48.0), (91.0, 54.0), (86.0, 55.0)],
    line((86.0, 55.0), (70.0, 58.0)),
    [(70.0, 58.0), (64.0, 64.0), (62.0, 70.0), (62.0, 80.0)],
    line((62.0, 80.0), (62.0, 100.0)),
];
const STRIPE: [[Point; 4]; 2] = [
    [(65.0, 37.0), (51.0, 29.0), (32.0, 36.0), (23.0, 56.0)],
    [(23.0, 68.0), (33.0, 56.0), (52.0, 56.0), (65.0, 37.0)],
];
const EYE: Point = (56.0, 40.0);

const fn line(a: Point, b: Point) -> [Point; 4] {
    [a, a, b, b]
}

/// The curves as short lines. Gaps between them are closed with straight lines.
fn outline(curves: &[[Point; 4]]) -> Vec<Point> {
    let point = |c: &[Point; 4], t: f32| {
        let s = 1.0 - t;
        let part = [s * s * s, 3.0 * s * s * t, 3.0 * s * t * t, t * t * t];
        let sum = |f: fn(&Point) -> f32| c.iter().zip(part).map(|(p, w)| f(p) * w).sum();
        (sum(|p| p.0), sum(|p| p.1))
    };
    curves
        .iter()
        .flat_map(|c| (0..=12).map(move |i| point(c, i as f32 / 12.0)))
        .collect()
}

fn inside(shape: &[Point], (x, y): Point) -> bool {
    let next = shape.iter().cycle().skip(1);
    let crossed = shape
        .iter()
        .zip(next)
        .filter(|(a, b)| (a.1 > y) != (b.1 > y) && x < a.0 + (y - a.1) / (b.1 - a.1) * (b.0 - a.0));
    crossed.count() % 2 == 1
}

fn duck(p: Point) -> Option<Color32> {
    static SHAPES: LazyLock<[Vec<Point>; 2]> = LazyLock::new(|| [outline(&HEAD), outline(&STRIPE)]);
    let [head, stripe] = &*SHAPES;
    if (p.0 - EYE.0).hypot(p.1 - EYE.1) < 4.2 {
        Some(TEXT)
    } else {
        (inside(head, p) && !inside(stripe, p)).then_some(TEAL)
    }
}

fn tile(p: Point) -> Option<Color32> {
    let corner = 22.0;
    let past = |v: f32| (corner - v.min(100.0 - v)).max(0.0);
    (past(p.0).hypot(past(p.1)) <= corner).then(|| duck(p).unwrap_or(PANEL))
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
    draw(size, tile)
}

/// Only the duck, without a background.
pub fn duck_rgba(size: u32) -> Vec<u8> {
    draw(size, duck)
}

fn draw(size: u32, color: fn(Point) -> Option<Color32>) -> Vec<u8> {
    const N: u32 = 6;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let (mut sum, mut hits) = ([0u32; 3], 0);
            for i in 0..N * N {
                let at =
                    |p: u32, s: u32| (p as f32 + (s as f32 + 0.5) / N as f32) * 100.0 / size as f32;
                if let Some(c) = color((at(x, i % N), at(y, i / N))) {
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
