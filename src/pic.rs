//! An image made for the terminal, with any graphics protocol (#227).
//!
//! Kitty goes through [`crate::kitty`] (the cells stated, more pixels than
//! the cells hold, see [`crate::zoom`]); Sixel, iTerm2 and half blocks
//! stay with ratatui-image as before. Zoomed, the shown part of the image
//! is cut out and enlarged first, for every protocol.
//!
//! [`build`] is slow (resizing, encoding): the preview calls it on a
//! worker. The red pen ([`crate::annotate`]) calls [`kitty_whole`] for its
//! own composed image.

use image::{imageops::FilterType, DynamicImage, RgbaImage};
use ratatui::{
    buffer::Buffer,
    layout::{Rect, Size},
    widgets::StatefulWidget,
};
use ratatui_image::{
    picker::{Picker, ProtocolType},
    protocol::StatefulProtocol,
    Resize, ResizeEncodeRender, StatefulImage,
};

use crate::i18n::tf;
use crate::kitty::{self, KittyImage};
use crate::zoom::{self, Crop, Layout, Scale, Zoom};

pub(crate) const RESIZE: Resize = Resize::Fit(None);

/// Draws the shown part of an image finer than the decoded image has it
/// (a PDF page drawn again, a photo decoded again): `crop` (in the
/// decoded image's pixels) made `size` pixels large, or None when that
/// failed or was stopped. Asked for only when the decoded image has fewer
/// pixels than wanted; the caller decides when it is worth it (see
/// [`crate::preview`]). Without it, or when it gives None, an image is
/// made with no more pixels than the decoded image has.
pub type Detail<'a> = Option<&'a dyn Fn(Crop, (u32, u32)) -> Option<DynamicImage>>;

/// What a [`Pic`] was made for: the image area and the zoom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewKey {
    pub area: Size,
    pub zoom: Zoom,
}

/// An image encoded for the terminal.
pub enum Pic {
    Kitty(KittyImage),
    Other(Box<StatefulProtocol>),
}

impl Pic {
    /// The cells it takes inside `area`.
    pub fn fitted(&self, area: Size) -> Size {
        match self {
            Pic::Kitty(k) => {
                let c = k.cells();
                Size::new(c.width.min(area.width), c.height.min(area.height))
            }
            Pic::Other(p) => p.size_for(RESIZE, area),
        }
    }

    /// Whether drawing into `area` would encode it again (ratatui-image
    /// does that on the UI thread, so the preview has a worker do it).
    pub fn needs_resize(&self, area: Size) -> bool {
        match self {
            // Made for its cells; another area is a new key.
            Pic::Kitty(_) => false,
            Pic::Other(p) => {
                let fitted = p.size_for(RESIZE, area);
                p.needs_resize(&RESIZE, fitted).is_some()
            }
        }
    }

    /// Whether it must be made again for `want`, having been made for
    /// `built`, from an image of `src` pixels with cells of `cell`
    /// pixels. Not when only the area changed and the image comes out
    /// the same (a small image keeps its size).
    pub fn needs_build(
        &self,
        built: ViewKey,
        want: ViewKey,
        src: (u32, u32),
        cell: (u16, u16),
    ) -> bool {
        if self.is_stale() {
            return true;
        }
        if built == want {
            return false;
        }
        match self {
            Pic::Kitty(_) => {
                built.zoom != want.zoom
                    || zoom::layout(src, kitty_area(built.area), cell, built.zoom)
                        != zoom::layout(src, kitty_area(want.area), cell, want.zoom)
            }
            Pic::Other(_) if built.zoom.is_whole() && want.zoom.is_whole() => {
                self.needs_resize(want.area)
            }
            Pic::Other(_) => true,
        }
    }

    /// A Kitty image the terminal may have lost (kura handed it to an
    /// editor or a player): to be made and sent again.
    pub fn is_stale(&self) -> bool {
        matches!(self, Pic::Kitty(k) if k.is_stale())
    }

    /// Bytes it holds besides the decoded image: a Kitty transmission not
    /// sent yet (the copy ratatui-image keeps is counted with the image).
    pub fn bytes(&self) -> usize {
        match self {
            Pic::Kitty(k) => k.bytes(),
            Pic::Other(_) => 0,
        }
    }

    /// Draw it into `rect` (the fitted cells).
    pub fn render(&mut self, rect: Rect, buf: &mut Buffer) {
        match self {
            Pic::Kitty(k) => k.render(rect, buf),
            Pic::Other(p) => StatefulImage::default()
                .resize(RESIZE)
                .render(rect, buf, p.as_mut()),
        }
    }
}

/// Encode `protocol` for `area` as the widget would when drawing it (so
/// the draw does not encode again on the UI thread).
pub(crate) fn encode_for(protocol: &mut StatefulProtocol, area: Size) -> Result<(), String> {
    if area.width == 0 || area.height == 0 {
        return Ok(());
    }
    let fitted = protocol.size_for(RESIZE, area);
    if let Some(size) = protocol.needs_resize(&RESIZE, fitted) {
        protocol.resize_encode(&RESIZE, size);
        if let Some(Err(e)) = protocol.last_encoding_result() {
            return Err(tf!("Cannot encode image: {e}", "画像を変換できない: {e}"));
        }
    }
    Ok(())
}

/// The shown part `crop` at `size` pixels drawn again by `detail`, when
/// `src` has fewer pixels than that and it could be.
fn finer(crop: Crop, size: (u32, u32), detail: Detail) -> Option<RgbaImage> {
    let draw = detail.filter(|_| size.0 > crop.w || size.1 > crop.h)?;
    Some(resized(draw(crop, size)?.to_rgba8(), size))
}

/// The shown part `crop` of `src` at `size` pixels, cut out of `src`.
fn region(src: &DynamicImage, crop: Crop, size: (u32, u32)) -> RgbaImage {
    let whole = crop.x == 0 && crop.y == 0 && crop.w == src.width() && crop.h == src.height();
    let part = if whole {
        src.to_rgba8()
    } else {
        src.crop_imm(crop.x, crop.y, crop.w, crop.h).to_rgba8()
    };
    resized(part, size)
}

fn resized(img: RgbaImage, size: (u32, u32)) -> RgbaImage {
    if img.dimensions() == size {
        img
    } else {
        image::imageops::resize(&img, size.0.max(1), size.1.max(1), FilterType::CatmullRom)
    }
}

/// `content` in the middle of a transparent canvas of `canvas` pixels.
fn on_canvas(content: &RgbaImage, canvas: (u32, u32)) -> RgbaImage {
    if content.dimensions() == canvas {
        return content.clone();
    }
    let mut out = RgbaImage::new(canvas.0, canvas.1);
    let x = canvas.0.saturating_sub(content.width()) / 2;
    let y = canvas.1.saturating_sub(content.height()) / 2;
    image::imageops::overlay(&mut out, content, i64::from(x), i64::from(y));
    out
}

/// The cell size of `picker` (width, height) in pixels.
pub fn cell(picker: &Picker) -> (u16, u16) {
    let f = picker.font_size();
    (f.width.max(1), f.height.max(1))
}

/// Make `src` for `key` with `picker`: Kitty as image `id` at `scale`,
/// other protocols as ratatui-image does (the shown part cut out first
/// when zoomed). The error is the line shown under the preview.
pub fn build(
    picker: &Picker,
    scale: Scale,
    src: &DynamicImage,
    key: ViewKey,
    id: u32,
    detail: Detail,
) -> Result<Pic, String> {
    let cell = cell(picker);
    if picker.protocol_type() == ProtocolType::Kitty {
        let area = kitty_area(key.area);
        let l = zoom::layout((src.width(), src.height()), area, cell, key.zoom)
            .ok_or_else(|| tf!("No room for the image", "画像を出す場所がない"))?;
        let scale = scale.get(cell);
        let wanted = zoom::pixels(&l, cell, scale, None, kitty::MAX_PIXELS);
        let (px, content) = match finer(l.crop, wanted.content, detail) {
            Some(content) => (wanted, content),
            // Nothing finer: never more pixels than the decoded image
            // has (enlarging is left to the terminal).
            None => {
                let have = Some((l.crop.w, l.crop.h));
                let px = zoom::pixels(&l, cell, scale, have, kitty::MAX_PIXELS);
                (px, region(src, l.crop, px.content))
            }
        };
        let canvas = on_canvas(&content, px.canvas);
        return KittyImage::new(&canvas, l.cells, id, picker.tmux_detected())
            .map(Pic::Kitty)
            .map_err(|e| tf!("Cannot show image: {e}", "画像を出せない: {e}"));
    }
    let mut protocol = if key.zoom.is_whole() {
        picker.new_resize_protocol(src.clone())
    } else {
        let l = zoom::layout((src.width(), src.height()), key.area, cell, key.zoom)
            .ok_or_else(|| tf!("No room for the image", "画像を出す場所がない"))?;
        let part =
            finer(l.crop, l.content, detail).unwrap_or_else(|| region(src, l.crop, l.content));
        picker.new_resize_protocol(DynamicImage::from(part))
    };
    encode_for(&mut protocol, key.area)?;
    Ok(Pic::Other(Box::new(protocol)))
}

/// The red pen's image for Kitty: `layout` of an image fitted whole,
/// with `content` (the composed image at [`kitty_pixels`]'s content
/// size) as image `id`.
pub fn kitty_whole(
    picker: &Picker,
    l: &Layout,
    content: &RgbaImage,
    canvas: (u32, u32),
    id: u32,
) -> Result<Pic, String> {
    let canvas = on_canvas(content, canvas);
    KittyImage::new(&canvas, l.cells, id, picker.tmux_detected())
        .map(Pic::Kitty)
        .map_err(|e| tf!("Cannot show image: {e}", "画像を出せない: {e}"))
}

/// The layout and pixels of an image of `src` pixels fitted whole into
/// `area` for Kitty, never with more pixels than it has.
pub fn kitty_pixels(
    picker: &Picker,
    scale: Scale,
    src: (u32, u32),
    area: Size,
) -> Option<(Layout, zoom::Pixels)> {
    let cell = cell(picker);
    let l = zoom::layout(src, kitty_area(area), cell, Zoom::default())?;
    let px = zoom::pixels(&l, cell, scale.get(cell), Some(src), kitty::MAX_PIXELS);
    Some((l, px))
}

/// `area` cut to the cells a Kitty placement can state (its diacritics
/// tell at most [`kitty::max_cells`] each way).
pub fn kitty_area(area: Size) -> Size {
    let most = kitty::max_cells();
    Size::new(area.width.min(most), area.height.min(most))
}

/// The area images are laid out in with `picker`: for Kitty, at most
/// [`kitty_area`].
pub fn layout_area(picker: &Picker, area: Size) -> Size {
    if is_kitty(picker) {
        kitty_area(area)
    } else {
        area
    }
}

/// Whether `picker` draws with Kitty (and so through [`crate::kitty`]).
pub fn is_kitty(picker: &Picker) -> bool {
    picker.protocol_type() == ProtocolType::Kitty
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui_image::FontSize;

    fn kitty_picker() -> Picker {
        kitty_picker_with(10, 20)
    }

    /// A Kitty picker with cells of `w` x `h` pixels.
    fn kitty_picker_with(w: u16, h: u16) -> Picker {
        #[expect(deprecated, reason = "a known font size, no terminal query")]
        let mut p = Picker::from_fontsize(FontSize::new(w, h));
        p.set_protocol_type(ProtocolType::Kitty);
        p
    }

    fn gradient(w: u32, h: u32) -> DynamicImage {
        let mut img = RgbaImage::new(w, h);
        for (x, y, p) in img.enumerate_pixels_mut() {
            *p = image::Rgba([(x % 256) as u8, (y % 256) as u8, 0x80, 0xff]);
        }
        DynamicImage::from(img)
    }

    fn key(w: u16, h: u16, zoom: Zoom) -> ViewKey {
        ViewKey {
            area: Size::new(w, h),
            zoom,
        }
    }

    #[test]
    fn kitty_states_the_fitted_cells() {
        let pic = build(
            &kitty_picker(),
            Scale::Fixed(2),
            &gradient(400, 200),
            key(40, 20, Zoom::default()),
            7,
            None,
        )
        .unwrap();
        assert!(matches!(pic, Pic::Kitty(_)));
        assert_eq!(pic.fitted(Size::new(40, 20)), Size::new(40, 10));
    }

    #[test]
    fn other_protocols_stay_with_ratatui_image() {
        let picker = Picker::halfblocks();
        let pic = build(
            &picker,
            Scale::Fixed(4),
            &gradient(64, 32),
            key(40, 20, Zoom::default()),
            7,
            None,
        )
        .unwrap();
        assert!(matches!(pic, Pic::Other(_)));
    }

    #[test]
    fn zoomed_part_is_drawn_again_finer_when_it_can() {
        use std::cell::Cell;
        let asked = Cell::new(None);
        let fine = |crop: Crop, size: (u32, u32)| {
            asked.set(Some((crop, size)));
            Some(gradient(size.0, size.1))
        };
        let z = Zoom::default().zoomed_in().unwrap().zoomed_in().unwrap();
        build(
            &kitty_picker(),
            Scale::Fixed(2),
            &gradient(400, 200),
            key(40, 20, z),
            7,
            Some(&fine),
        )
        .unwrap();
        let (crop, size) = asked.get().expect("drawn again");
        // ×2 of 400x200 fitted to 400x200: 800x400, 400x400 of it shown
        // (200x200 of the image) made at twice the pixels.
        assert_eq!((crop.w, crop.h), (200, 200));
        assert_eq!(size, (800, 800));
    }

    /// A Kitty placement states at most 297 cells each way; other
    /// protocols use the whole area.
    #[test]
    fn only_kitty_keeps_to_the_cells_it_can_state() {
        let most = kitty::max_cells();
        let z = Zoom::default().zoomed_in().unwrap();
        // Kitty with small cells (2x4 pixels): a small image is wider
        // than the cells a placement can state, and has the pixels for
        // them. Half blocks (cells of 10x20): 3000 pixels across take
        // more than 297 of the 400 cells.
        let src = gradient(3000, 100);
        let pic = build(
            &kitty_picker_with(2, 4),
            Scale::Fixed(1),
            &src,
            key(400, 20, z),
            7,
            None,
        )
        .unwrap();
        let fitted = pic.fitted(Size::new(400, 20));
        assert!(fitted.width <= most, "{fitted:?}");
        // Made for those cells (not squeezed into them): cells of 2x4,
        // within the pixel limit.
        let Pic::Kitty(k) = &pic else { panic!("Kitty") };
        assert_eq!(k.pixels().0, u32::from(fitted.width) * 2);
        let pic = build(
            &Picker::halfblocks(),
            Scale::Fixed(1),
            &src,
            key(400, 20, z),
            7,
            None,
        )
        .unwrap();
        assert!(pic.fitted(Size::new(400, 20)).width > most);
    }

    /// Nothing finer (no way to draw it, or drawing it failed or was
    /// stopped): no more pixels than the image has, the terminal enlarges.
    #[test]
    fn nothing_finer_keeps_to_the_pixels_the_image_has() {
        let z = Zoom::default()
            .zoomed_in()
            .and_then(Zoom::zoomed_in)
            .and_then(Zoom::zoomed_in)
            .unwrap();
        let pixels = |detail: Detail| {
            let pic = build(
                &kitty_picker(),
                Scale::Fixed(4),
                &gradient(100, 50),
                key(40, 20, z),
                7,
                detail,
            )
            .unwrap();
            match pic {
                Pic::Kitty(k) => k.pixels(),
                Pic::Other(_) => panic!("Kitty"),
            }
        };
        let failed = |_: Crop, _: (u32, u32)| -> Option<DynamicImage> { None };
        let drawn = |_: Crop, size: (u32, u32)| Some(gradient(size.0, size.1));
        let without = pixels(None);
        assert_eq!(pixels(Some(&failed)), without);
        // 100x50 shown 300x150 (×3) in cells of 10x20: the cells' pixels.
        assert_eq!(without, (300, 160));
        let finer = pixels(Some(&drawn));
        assert_eq!(finer, (without.0 * 4, without.1 * 4));
    }

    #[test]
    fn enough_pixels_are_not_drawn_again() {
        let fine = |_: Crop, _: (u32, u32)| -> Option<DynamicImage> {
            panic!("the decoded image has enough pixels");
        };
        // 1000 pixels across, 800 wanted (400 x 2).
        build(
            &kitty_picker(),
            Scale::Fixed(2),
            &gradient(1000, 500),
            key(40, 20, Zoom::default()),
            7,
            Some(&fine),
        )
        .unwrap();
    }
}
