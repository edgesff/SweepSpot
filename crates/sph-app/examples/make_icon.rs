//! Renders the app icon from its SVG sources into the files the build embeds:
//!
//! - `assets/app.ico`: every size Windows asks for (16–256 px), built into the exe by `build.rs`
//!   (Explorer, the taskbar, Alt+Tab, shortcuts).
//! - `assets/icon.png`: 256 px, the window icon set in `app.slint` (used on Linux).
//!
//! `assets/icon-small.svg` is drawn for 16–32 px (heavier line, no grid), `assets/icon.svg` for
//! the larger sizes. Run after editing either:
//!
//! ```text
//! cargo run -p sph-app --example make_icon
//! ```

use std::path::Path;

use resvg::{tiny_skia, usvg};

/// (size in px, drawn from the small design).
const SIZES: [(u32, bool); 10] = [
    (16, true),
    (20, true),
    (24, true),
    (32, true),
    (40, false),
    (48, false),
    (64, false),
    (96, false),
    (128, false),
    (256, false),
];

fn main() {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    let large = load(&assets.join("icon.svg"));
    let small = load(&assets.join("icon-small.svg"));

    let images: Vec<(u32, tiny_skia::Pixmap)> =
        SIZES.iter().map(|&(size, use_small)| (size, render(if use_small { &small } else { &large }, size))).collect();

    let ico = encode_ico(&images);
    write(&assets.join("app.ico"), &ico);

    let png = render(&large, 256).encode_png().expect("PNG encoding failed");
    write(&assets.join("icon.png"), &png);
}

fn load(path: &Path) -> usvg::Tree {
    let data = std::fs::read(path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    usvg::Tree::from_data(&data, &usvg::Options::default())
        .unwrap_or_else(|e| panic!("{} is not valid SVG: {e}", path.display()))
}

fn render(tree: &usvg::Tree, size: u32) -> tiny_skia::Pixmap {
    let mut pixmap = tiny_skia::Pixmap::new(size, size).expect("non-zero size");
    let scale = size as f32 / tree.size().width().max(tree.size().height());
    resvg::render(tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    pixmap
}

fn write(path: &Path, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap_or_else(|e| panic!("cannot write {}: {e}", path.display()));
    println!("wrote {} ({} bytes)", path.display(), bytes.len());
}

/// An .ico file: PNG for 256 px (as Windows' own icons do), 32-bit BMP below that, which
/// every Windows API and resource compiler reads.
fn encode_ico(images: &[(u32, tiny_skia::Pixmap)]) -> Vec<u8> {
    let entries: Vec<Vec<u8>> = images
        .iter()
        .map(
            |(size, pixmap)| {
                if *size >= 256 {
                    pixmap.encode_png().expect("PNG encoding failed")
                } else {
                    encode_dib(pixmap)
                }
            },
        )
        .collect();

    let count = u16::try_from(images.len()).expect("too many icon sizes");
    let mut out = Vec::new();
    // ICONDIR: reserved, type 1 = icon, image count.
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    let mut offset = 6 + 16 * images.len();
    for ((size, _), data) in images.iter().zip(&entries) {
        // ICONDIRENTRY: width and height (0 means 256), palette size, reserved, planes,
        // bits per pixel, data size, data offset.
        let dim = if *size >= 256 { 0 } else { *size as u8 };
        out.extend_from_slice(&[dim, dim, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += data.len();
    }
    for data in &entries {
        out.extend_from_slice(data);
    }
    out
}

/// One icon image as a DIB: BITMAPINFOHEADER (height doubled to cover the mask), BGRA rows
/// bottom-up with straight alpha, then the 1-bit AND mask (set where fully transparent).
fn encode_dib(pixmap: &tiny_skia::Pixmap) -> Vec<u8> {
    let (w, h) = (pixmap.width() as usize, pixmap.height() as usize);
    let mask_stride = w.div_ceil(32) * 4;
    let mut out = Vec::with_capacity(40 + w * h * 4 + mask_stride * h);
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(2 * h as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&((w * h * 4) as u32).to_le_bytes());
    out.extend_from_slice(&[0; 16]); // resolution, palette: unused

    let pixels = pixmap.pixels();
    let mut mask = vec![0u8; mask_stride * h];
    for (row_out, y) in (0..h).rev().enumerate() {
        for x in 0..w {
            let c = pixels[y * w + x].demultiply();
            out.extend_from_slice(&[c.blue(), c.green(), c.red(), c.alpha()]);
            if c.alpha() == 0 {
                mask[row_out * mask_stride + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    out.extend_from_slice(&mask);
    out
}
