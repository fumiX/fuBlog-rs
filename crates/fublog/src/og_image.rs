//! Share image of a post (`og:image`, 1280×640 PNG), ported from `opengraph.ts`:
//! key visual in an orange frame on the left (a placeholder if the post has none), title and date on the right.

use ab_glyph::{Font, FontRef, PxScale, ScaleFont};
use tiny_skia::{Color, IntSize, Paint, Pixmap, PixmapPaint, PremultipliedColorU8, Rect, Transform};

pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 640;
const IMAGE_SIZE: u32 = 600;
const TEXT_X: f32 = 660.0;
const TEXT_WIDTH: f32 = 600.0;
const MAX_LINES: usize = 6;

static BOLD: &[u8] = include_bytes!("../static/fonts/Roboto/Roboto-Bold.ttf");
static REGULAR: &[u8] = include_bytes!("../static/fonts/Roboto/Roboto-Regular.ttf");

/// Renders the share image. An undecodable key visual is replaced by the placeholder.
pub fn render(title: &str, date: &str, keyvisual: Option<&[u8]>) -> anyhow::Result<Vec<u8>> {
    let bold = FontRef::try_from_slice(BOLD)?;
    let regular = FontRef::try_from_slice(REGULAR)?;
    let mut pixmap = Pixmap::new(WIDTH, HEIGHT).ok_or_else(|| anyhow::anyhow!("invalid image size"))?;
    pixmap.fill(Color::from_rgba8(48, 48, 48, 255));

    fill_rect(&mut pixmap, 10.0, 10.0, 620.0, 620.0, Color::from_rgba8(0xff, 0x9c, 0x00, 255));
    match keyvisual.and_then(|bytes| cover_image(bytes).inspect_err(|e| tracing::warn!("Key visual: {e}")).ok()) {
        Some(image) => pixmap.draw_pixmap(20, 20, image.as_ref(), &PixmapPaint::default(), Transform::identity(), None),
        None => fill_rect(&mut pixmap, 20.0, 20.0, 600.0, 600.0, Color::from_rgba8(248, 249, 250, 102)),
    }

    let white = [248, 249, 250];
    let title_scale = PxScale::from(48.0);
    for (i, line) in wrap(&bold, title_scale, title, TEXT_WIDTH, MAX_LINES).iter().enumerate() {
        draw_text(&mut pixmap, &bold, title_scale, TEXT_X, 120.0 + i as f32 * 60.0, line, white);
    }
    draw_text(&mut pixmap, &regular, PxScale::from(24.0), TEXT_X, 620.0, date, white);

    Ok(pixmap.encode_png()?)
}

fn fill_rect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, color: Color) {
    let mut paint = Paint::default();
    paint.set_color(color);
    if let Some(rect) = Rect::from_xywh(x, y, w, h) {
        pixmap.fill_rect(rect, &paint, Transform::identity(), None);
    }
}

/// Decodes an image and scales/crops it to fill the 600×600 square (like CSS `object-fit: cover`).
fn cover_image(bytes: &[u8]) -> anyhow::Result<Pixmap> {
    let image = image::load_from_memory(bytes)?;
    let image = image.resize_to_fill(IMAGE_SIZE, IMAGE_SIZE, image::imageops::FilterType::Triangle).to_rgba8();
    let data: Vec<u8> = image
        .pixels()
        .flat_map(|p| {
            let [r, g, b, a] = p.0;
            let premultiply = |c: u8| ((c as u16 * a as u16 + 127) / 255) as u8;
            [premultiply(r), premultiply(g), premultiply(b), a]
        })
        .collect();
    let size = IntSize::from_wh(IMAGE_SIZE, IMAGE_SIZE).ok_or_else(|| anyhow::anyhow!("invalid size"))?;
    Pixmap::from_vec(data, size).ok_or_else(|| anyhow::anyhow!("invalid image data"))
}

fn text_width(font: &FontRef, scale: PxScale, text: &str) -> f32 {
    let font = font.as_scaled(scale);
    let mut width = 0.0;
    let mut previous = None;
    for c in text.chars() {
        let id = font.glyph_id(c);
        if let Some(prev) = previous {
            width += font.kern(prev, id);
        }
        width += font.h_advance(id);
        previous = Some(id);
    }
    width
}

/// Wraps the text into lines of at most `max_width`; more than `max_lines` lines are cut and followed by "…".
fn wrap(font: &FontRef, scale: PxScale, text: &str, max_width: f32, max_lines: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        match lines.last_mut() {
            Some(line) if text_width(font, scale, &format!("{line} {word}")) <= max_width => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.to_string()),
        }
    }
    if lines.len() > max_lines {
        lines.truncate(max_lines);
        lines.push("…".to_string());
    }
    lines
}

/// Draws a line of text with its baseline at `y` (the background is opaque).
fn draw_text(pixmap: &mut Pixmap, font: &FontRef, scale: PxScale, x: f32, y: f32, text: &str, rgb: [u8; 3]) {
    let scaled = font.as_scaled(scale);
    let (width, height) = (pixmap.width() as i32, pixmap.height() as i32);
    let pixels = pixmap.pixels_mut();
    let mut caret = x;
    let mut previous = None;
    for c in text.chars() {
        let id = scaled.glyph_id(c);
        if let Some(prev) = previous {
            caret += scaled.kern(prev, id);
        }
        previous = Some(id);
        let glyph = id.with_scale_and_position(scale, ab_glyph::point(caret, y));
        caret += scaled.h_advance(id);
        let Some(outlined) = font.outline_glyph(glyph) else { continue };
        let bounds = outlined.px_bounds();
        outlined.draw(|gx, gy, coverage| {
            let (px, py) = (bounds.min.x as i32 + gx as i32, bounds.min.y as i32 + gy as i32);
            if px < 0 || py < 0 || px >= width || py >= height {
                return;
            }
            let pixel = &mut pixels[(py * width + px) as usize];
            let blend = |src: u8, dst: u8| (src as f32 * coverage + dst as f32 * (1.0 - coverage)).round() as u8;
            let blended = PremultipliedColorU8::from_rgba(
                blend(rgb[0], pixel.red()),
                blend(rgb[1], pixel.green()),
                blend(rgb[2], pixel.blue()),
                255,
            );
            if let Some(color) = blended {
                *pixel = color;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_titles_are_wrapped_and_cut() {
        let font = FontRef::try_from_slice(BOLD).unwrap();
        let scale = PxScale::from(48.0);
        let lines = wrap(&font, scale, "Kurz", TEXT_WIDTH, MAX_LINES);
        assert_eq!(lines, vec!["Kurz"]);
        let long = "Codesharing von Android-App und PWA. Teil 1: Kotlin-Code von Android ins Web bringen ".repeat(4);
        let lines = wrap(&font, scale, &long, TEXT_WIDTH, MAX_LINES);
        assert_eq!(lines.len(), MAX_LINES + 1);
        assert_eq!(lines.last().unwrap(), "…");
        assert!(lines[..MAX_LINES].iter().all(|l| text_width(&font, scale, l) <= TEXT_WIDTH));
    }

    #[test]
    fn renders_png() {
        let png = render("Ein Titel", "28.11.2026", None).unwrap();
        let decoded = image::load_from_memory(&png).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (WIDTH, HEIGHT));
        // an undecodable key visual falls back to the placeholder
        assert!(render("Ein Titel", "28.11.2026", Some(b"no image")).is_ok());
    }
}
