//! Embeds the application icon and manifest into `scribehook.exe`.
//!
//! The icon is drawn here, at build time, so the repository holds no binary art.

use std::path::Path;

/// Icon sizes in pixels; Windows picks the closest one per context.
const SIZES: [u32; 4] = [16, 32, 48, 256];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=res/app.manifest");

    let out = std::env::var("OUT_DIR").expect("OUT_DIR is set by cargo");
    let ico = Path::new(&out).join("scribehook.ico");
    std::fs::write(&ico, ico_file(&SIZES)).expect("write icon");

    let manifest = std::fs::read_to_string("res/app.manifest").expect("read manifest");
    let mut res = winresource::WindowsResource::new();
    res.set_icon(ico.to_str().expect("OUT_DIR is valid UTF-8"))
        .set_manifest(&manifest)
        .set("FileDescription", "ScribeHook")
        .set("ProductName", "ScribeHook");
    res.compile().expect("compile Windows resources");
}

/// RGBA pixels of the glyph at `size`: a dark rounded square holding a red dot.
fn glyph(size: u32) -> Vec<[u8; 4]> {
    let s = size as f32;
    let mut px = Vec::with_capacity((size * size) as usize);
    for y in 0..size {
        for x in 0..size {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            // Rounded square: signed distance to a box with corner radius r.
            let r = s * 0.22;
            let half = s / 2.0;
            let qx = (fx - half).abs() - (half - r);
            let qy = (fy - half).abs() - (half - r);
            let outside =
                (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
            let square = (0.5 - outside).clamp(0.0, 1.0);
            // Dot in the middle.
            let d = ((fx - half).powi(2) + (fy - half).powi(2)).sqrt() - s * 0.27;
            let dot = (0.5 - d).clamp(0.0, 1.0);
            // Brand colors of the exe icon, fixed at build time and deliberately separate from
            // the runtime theme (theme.rs); the tray states take their colors from the theme.
            let bg = [32.0, 34.0, 40.0];
            let red = [222.0, 48.0, 48.0];
            let c: Vec<u8> = (0..3)
                .map(|i| (bg[i] * (1.0 - dot) + red[i] * dot).round() as u8)
                .collect();
            px.push([c[0], c[1], c[2], (square * 255.0).round() as u8]);
        }
    }
    px
}

/// A multi-size `.ico` with 32-bit BMP entries.
fn ico_file(sizes: &[u32]) -> Vec<u8> {
    let images: Vec<Vec<u8>> = sizes.iter().map(|&s| bmp_entry(s, &glyph(s))).collect();
    let mut f = Vec::new();
    f.extend_from_slice(&0u16.to_le_bytes()); // reserved
    f.extend_from_slice(&1u16.to_le_bytes()); // type: icon
    f.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (&s, img) in sizes.iter().zip(&images) {
        let dim = if s >= 256 { 0 } else { s as u8 }; // 0 means 256
        f.extend_from_slice(&[dim, dim, 0, 0]);
        f.extend_from_slice(&1u16.to_le_bytes()); // planes
        f.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        f.extend_from_slice(&(img.len() as u32).to_le_bytes());
        f.extend_from_slice(&offset.to_le_bytes());
        offset += img.len() as u32;
    }
    for img in images {
        f.extend_from_slice(&img);
    }
    f
}

/// BITMAPINFOHEADER + bottom-up BGRA pixels + an all-zero AND mask.
fn bmp_entry(size: u32, px: &[[u8; 4]]) -> Vec<u8> {
    let mask_row = size.div_ceil(32) * 4;
    let mut b = Vec::new();
    b.extend_from_slice(&40u32.to_le_bytes());
    b.extend_from_slice(&(size as i32).to_le_bytes());
    b.extend_from_slice(&((size * 2) as i32).to_le_bytes()); // XOR + AND masks
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&32u16.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    b.extend_from_slice(&(size * size * 4 + mask_row * size).to_le_bytes());
    b.extend_from_slice(&[0; 16]); // resolution and palette fields
    for y in (0..size).rev() {
        for x in 0..size {
            let [r, g, bl, a] = px[(y * size + x) as usize];
            b.extend_from_slice(&[bl, g, r, a]);
        }
    }
    b.resize(b.len() + (mask_row * size) as usize, 0);
    b
}
