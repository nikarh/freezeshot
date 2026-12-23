//! The selection's size in pixels, next to it

use std::{
    process::Command,
    sync::{Arc, OnceLock},
    thread,
};

use swash::{
    CacheKey, FontRef,
    scale::{Render, ScaleContext, Source},
};

use crate::geometry::Size;

/// The desktop's sans-serif font, once it is there: finding it takes longer than showing the screen, so nothing waits
/// for it
#[derive(Clone, Default)]
pub struct LabelFont(Arc<OnceLock<Font>>);

pub struct Font {
    data: Vec<u8>,
    offset: u32,
    key: CacheKey,
}

impl Font {
    fn new(data: Vec<u8>, index: usize) -> Option<Self> {
        let FontRef { offset, key, .. } = FontRef::from_index(&data, index)?;
        Some(Self { data, offset, key })
    }

    fn get(&self) -> FontRef<'_> {
        FontRef {
            data: &self.data,
            offset: self.offset,
            key: self.key,
        }
    }
}

impl LabelFont {
    pub fn load() -> Self {
        let font = Self::default();
        let loading = font.clone();
        thread::spawn(move || {
            if let Some(found) = find() {
                let _ = loading.0.set(found);
            }
        });
        font
    }

    pub fn get(&self) -> Option<&Font> {
        self.0.get()
    }
}

fn find() -> Option<Font> {
    let output = Command::new("fc-match")
        .args(["-f", "%{index} %{file}", "sans-serif"])
        .output()
        .ok()?;
    let found = String::from_utf8(output.stdout).ok()?;
    let (index, file) = found.split_once(' ')?;
    // The upper half is the instance of a variable font
    let index = index.parse::<usize>().ok()? & 0xffff;
    Font::new(std::fs::read(file).ok()?, index)
}

/// Dark, at nine tenths, as premultiplied BGRA
const BACKGROUND: [u8; 4] = [0x1b, 0x1b, 0x1b, 0xe6];

/// The text in white on the background
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap
)]
pub fn draw(font: &Font, text: &str, height: i32) -> (Size, Vec<u8>) {
    let font = font.get();
    // The font's own height, from the top of the highest letter to the bottom of the lowest, over most of the label's
    let metrics = font.metrics(&[]);
    let size = height as f32 * 0.78 * f32::from(metrics.units_per_em) / (metrics.ascent + metrics.descent);
    let metrics = metrics.scale(size);
    let padding = height as f32 * 0.35;
    let baseline = ((height as f32 + metrics.ascent - metrics.descent) / 2.0).round() as i32;

    let advances = font.glyph_metrics(&[]).scale(size);
    let mut context = ScaleContext::new();
    let mut scaler = context.builder(font).size(size).build();
    let mut advance = padding;
    let mut glyphs = Vec::new();
    for c in text.chars() {
        let id = font.charmap().map(c);
        let image = Render::new(&[Source::Outline])
            .offset((advance.fract(), 0.0).into())
            .render(&mut scaler, id);
        glyphs.extend(image.map(|image| (advance as i32, image)));
        advance += advances.advance_width(id);
    }

    let width = (advance + padding).ceil() as usize;
    let height = height as usize;
    let mut pixels = BACKGROUND.repeat(width * height);
    for (left, image) in glyphs {
        let row = (image.placement.width as usize).max(1);
        for (index, coverage) in image.data.iter().enumerate() {
            let x = left + image.placement.left + (index % row) as i32;
            let y = baseline - image.placement.top + (index / row) as i32;
            let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
                continue;
            };
            if x >= width {
                continue;
            }
            if let Some(pixel) = pixels.as_chunks_mut::<4>().0.get_mut(y * width + x) {
                for c in pixel {
                    *c += (u16::from(255 - *c) * u16::from(*coverage) / 255) as u8;
                }
            }
        }
    }
    ((width as i32, height as i32), pixels)
}
