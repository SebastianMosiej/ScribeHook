//! The app's glyph: a rounded square holding a dot. One drawing for the exe icon
//! (`build.rs` includes this file with `#[path]`) and the tray icon, so the two never
//! diverge. Plain RGBA colors only: a build script cannot use egui.

/// RGBA pixels, row by row from the top, of the glyph at `size`×`size`: a `body`-colored
/// rounded square holding a `dot`-colored dot. The colors' alpha is ignored; the shape
/// gives the alpha (anti-aliased edges, transparent corners).
pub fn draw(size: u32, body: [u8; 4], dot: [u8; 4]) -> Vec<[u8; 4]> {
    let s = size as f32;
    let half = s / 2.0;
    // Corner radius of the square and radius of the dot, relative to the size.
    let corner = s * 0.22;
    let dot_radius = s * 0.27;
    let mut px = Vec::with_capacity((size * size) as usize);
    for y in 0..size {
        for x in 0..size {
            let (fx, fy) = (x as f32 + 0.5 - half, y as f32 + 0.5 - half);
            // Signed distance to a box with rounded corners; coverage from it.
            let qx = fx.abs() - (half - corner);
            let qy = fy.abs() - (half - corner);
            let outside =
                (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - corner;
            let square = (0.5 - outside).clamp(0.0, 1.0);
            let in_dot = (0.5 - ((fx * fx + fy * fy).sqrt() - dot_radius)).clamp(0.0, 1.0);
            let mix = |i: usize| {
                (f32::from(body[i]) * (1.0 - in_dot) + f32::from(dot[i]) * in_dot).round() as u8
            };
            px.push([mix(0), mix(1), mix(2), (square * 255.0).round() as u8]);
        }
    }
    px
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dot_in_the_middle_transparent_corners() {
        let (body, dot) = ([10, 20, 30, 255], [200, 50, 60, 255]);
        let px = draw(32, body, dot);
        assert_eq!(px.len(), 32 * 32);
        assert_eq!(px[16 * 32 + 16], [200, 50, 60, 255]);
        assert_eq!(px[0][3], 0, "corner is transparent");
        // Between the dot and the edge: body color, opaque.
        assert_eq!(px[16 * 32 + 2], [10, 20, 30, 255]);
    }
}
