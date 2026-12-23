//! The picture as a card: a border with round corners around it, and a shadow

use crate::{
    config::Preview,
    frame::Picture,
    geometry::{Rect, Size},
};

/// Of the shadow, where it is darkest
const DARKNESS: f32 = 0.45;

pub struct Card {
    /// In the screen's own pixels, premultiplied BGRA
    pub pixels: Vec<u8>,
    pub size: Size,
    /// In the compositor's units
    pub logical: Size,
    /// Where the card is in that, without the shadow
    pub solid: Rect,
    /// The room the shadow takes on each side
    pub shadow: i32,
}

/// How far a point is outside of a rectangle with round corners around the origin, negative inside
fn distance((x, y): (f32, f32), (half_width, half_height): (f32, f32), radius: f32) -> f32 {
    let radius = radius.min(half_width).min(half_height);
    let (dx, dy) = (x.abs() - half_width + radius, y.abs() - half_height + radius);
    dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius
}

/// The picture made smaller: each pixel is the mean of what it covers
fn shrink(picture: &Picture, size: (usize, usize)) -> Vec<[f32; 3]> {
    let (width, height) = picture.size;
    let (width, height) = (width.unsigned_abs() as usize, height.unsigned_abs() as usize);
    let (pixels, _) = picture.rgb.as_chunks::<3>();
    let mut out = Vec::with_capacity(size.0 * size.1);
    for y in 0..size.1 {
        let rows = y * height / size.1..((y + 1) * height).div_ceil(size.1);
        for x in 0..size.0 {
            let columns = x * width / size.0..((x + 1) * width).div_ceil(size.0);
            let mut sum = [0_u32; 3];
            let mut count = 0_u32;
            for row in rows.clone() {
                let line = pixels.get(row * width + columns.start..row * width + columns.end);
                for pixel in line.unwrap_or_default() {
                    for (sum, value) in sum.iter_mut().zip(pixel) {
                        *sum += u32::from(*value);
                    }
                    count += 1;
                }
            }
            #[allow(clippy::cast_precision_loss)]
            out.push(sum.map(|sum| sum as f32 / count.max(1) as f32));
        }
    }
    out
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap
)]
pub fn draw(picture: &Picture, style: &Preview, scale: f64) -> Card {
    let scale = scale as f32;
    let (full_width, full_height) = (picture.size.0 as f32, picture.size.1 as f32);
    let shrunk = (f32::from(style.width) * scale / full_width)
        .min(f32::from(style.height) * scale / full_height)
        .min(1.0);
    let inner = (
        ((full_width * shrunk).round() as usize).max(1),
        ((full_height * shrunk).round() as usize).max(1),
    );
    let image = shrink(picture, inner);

    let units = |value: u16| (f32::from(value) * scale).round();
    let (border, radius, shadow) = (units(style.border), units(style.radius), units(style.shadow));
    let logical = |inner: usize| ((inner as f32 + 2.0 * (border + shadow)) / scale).ceil();
    let logical = (logical(inner.0), logical(inner.1));
    let size = (
        (logical.0 * scale).round() as usize,
        (logical.1 * scale).round() as usize,
    );

    let half_image = (inner.0 as f32 / 2.0, inner.1 as f32 / 2.0);
    let half_card = (half_image.0 + border, half_image.1 + border);
    let center = (shadow + half_card.0, shadow + half_card.1);
    let color = style.border_color.0.map(f32::from);
    let [red, green, blue, opacity] = color;
    let opacity = opacity / 255.0;

    let mut pixels = Vec::with_capacity(size.0 * size.1 * 4);
    for y in 0..size.1 {
        for x in 0..size.0 {
            let at = (x as f32 + 0.5 - center.0, y as f32 + 0.5 - center.1);
            let card = (0.5 - distance(at, half_card, radius)).clamp(0.0, 1.0);
            let shown = (0.5 - distance(at, half_image, (radius - border).max(0.0))).clamp(0.0, 1.0);
            // Falls a little, as from a light above, and is gone at the edge of the buffer
            let below = distance((at.0, at.1 - shadow / 4.0), half_card, radius);
            let reach = (1.0 - below.max(0.0) / (shadow * 0.75).max(1.0)).clamp(0.0, 1.0);
            let shade = if shadow > 0.0 { DARKNESS * reach * reach } else { 0.0 };

            let column = (x as f32 - shadow - border) as usize;
            let row = (y as f32 - shadow - border) as usize;
            let [r, g, b] = image
                .get(row.min(inner.1 - 1) * inner.0 + column.min(inner.0 - 1))
                .copied()
                .unwrap_or_default();
            // The picture over the border, both over the shadow
            let mix = |picture: f32, border: f32| (picture * shown + border * opacity * (1.0 - shown)) * card;
            let covered = (shown + opacity * (1.0 - shown)) * card;
            let alpha = covered + shade * (1.0 - covered);
            pixels.extend([
                mix(b, blue).round() as u8,
                mix(g, green).round() as u8,
                mix(r, red).round() as u8,
                (alpha * 255.0).round() as u8,
            ]);
        }
    }
    let units = |value: f32| (value / scale).round() as i32;
    Card {
        pixels,
        size: (size.0 as i32, size.1 as i32),
        logical: (logical.0 as i32, logical.1 as i32),
        solid: Rect {
            x: units(shadow),
            y: units(shadow),
            width: units(half_card.0 * 2.0),
            height: units(half_card.1 * 2.0),
        },
        shadow: units(shadow),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(card: &Card, x: i32, y: i32) -> Option<[u8; 4]> {
        let index = usize::try_from(y * card.size.0 + x).ok()?;
        card.pixels.as_chunks::<4>().0.get(index).copied()
    }

    #[test]
    fn a_big_picture_fits_and_a_small_one_keeps_its_size() {
        let picture = |width: i32, height: i32| Picture {
            size: (width, height),
            rgb: [200, 100, 50].repeat(usize::try_from(width * height).unwrap_or_default()),
        };
        let style = Preview::default();
        let big = draw(&picture(3840, 2160), &style, 1.0);
        assert_eq!((big.solid.width, big.solid.height), (320 + 16, 180 + 16));
        let small = draw(&picture(30, 20), &style, 2.0);
        assert_eq!((small.solid.width, small.solid.height), (15 + 16, 10 + 16));

        assert_eq!(pixel(&big, big.size.0 / 2, big.size.1 / 2), Some([50, 100, 200, 255]));
        assert_eq!(pixel(&big, 20 + 4, big.size.1 / 2), Some([0xf6, 0xf1, 0xf0, 255]));
        assert_eq!(pixel(&big, 0, 0), Some([0, 0, 0, 0]));
        assert_eq!(pixel(&big, big.size.0 - 1, big.size.1 - 1), Some([0, 0, 0, 0]));
    }
}
