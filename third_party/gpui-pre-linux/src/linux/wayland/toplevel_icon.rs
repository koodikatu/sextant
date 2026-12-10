//! The window icon (`WindowParams::icon`) on Wayland, through the `xdg-toplevel-icon-v1`
//! protocol.
//!
//! Added by Sextant's patch (see `third_party/README.md` in the Sextant repository). Without the
//! protocol, a compositor finds a toplevel's icon only through its `app_id` and an installed
//! desktop entry, so an app that is not installed shows a generic icon. Compositors that don't
//! offer the protocol keep doing that: nothing is sent to them.

use std::{
    fs::File,
    io::{self, Write as _},
    os::fd::AsFd as _,
};

use rustix::fs::{MemfdFlags, memfd_create};
use wayland_client::protocol::{wl_buffer, wl_shm};
use wayland_protocols::xdg::shell::client::xdg_toplevel;
use wayland_protocols::xdg::toplevel_icon::v1::client::xdg_toplevel_icon_v1;

use crate::linux::Globals;

/// The bytes per pixel of `wl_shm`'s `argb8888` format.
const BYTES_PER_PIXEL: u32 = 4;

/// The largest icon edge, in pixels, that is sent to the compositor. Larger icons are left out,
/// so the size of the shared memory always fits the protocol's 32-bit sizes.
const MAX_EDGE: u32 = 1024;

/// An icon set on a toplevel. The icon and its buffer live as long as the toplevel: the protocol
/// requires the buffer to outlive the icon object, and not every compositor copies the pixels
/// when the icon is set.
pub(crate) struct ToplevelIcon {
    icon: xdg_toplevel_icon_v1::XdgToplevelIconV1,
    buffer: wl_buffer::WlBuffer,
}

impl ToplevelIcon {
    /// Sets the RGBA image `rgba` (`width` × `height` pixels, rows top to bottom) as the icon of
    /// `toplevel`. It is applied with the surface's next commit.
    ///
    /// Returns `None`, and leaves the toplevel's icon to the compositor, if the compositor doesn't
    /// offer `xdg-toplevel-icon-v1`, if the image is empty or too large, or if the shared memory for
    /// it can't be created.
    pub(crate) fn set(
        globals: &Globals,
        toplevel: &xdg_toplevel::XdgToplevel,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Option<Self> {
        let manager = globals.toplevel_icon_manager.as_ref()?;
        let (edge, pixels) = argb8888_square(width, height, rgba)?;
        let buffer = match shm_buffer(globals, edge, &pixels) {
            Ok(buffer) => buffer,
            Err(error) => {
                log::warn!("The window icon could not be shared with the compositor: {error}");
                return None;
            }
        };
        let icon = manager.create_icon(&globals.qh, ());
        icon.add_buffer(&buffer, 1);
        manager.set_icon(toplevel, Some(&icon));
        Some(Self { icon, buffer })
    }

    /// Destroys the icon and then its buffer, in the order the protocol requires. The toplevel
    /// keeps its icon until it is destroyed.
    pub(crate) fn destroy(self) {
        self.icon.destroy();
        self.buffer.destroy();
    }
}

/// Creates a `wl_shm` buffer of `edge` × `edge` pixels in the `argb8888` format, holding
/// `pixels`.
fn shm_buffer(globals: &Globals, edge: u32, pixels: &[u8]) -> io::Result<wl_buffer::WlBuffer> {
    let mut file = File::from(memfd_create(c"gpui-toplevel-icon", MemfdFlags::CLOEXEC)?);
    file.write_all(pixels)?;
    let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
    let size = i32::try_from(pixels.len()).map_err(|_| invalid())?;
    let edge = i32::try_from(edge).map_err(|_| invalid())?;
    let stride = edge
        .checked_mul(BYTES_PER_PIXEL as i32)
        .ok_or_else(invalid)?;
    let pool = globals.shm.create_pool(file.as_fd(), size, &globals.qh, ());
    let buffer = pool.create_buffer(
        0,
        edge,
        edge,
        stride,
        wl_shm::Format::Argb8888,
        &globals.qh,
        (),
    );
    // The buffer keeps the pool's memory; the pool itself is no longer needed.
    pool.destroy();
    Ok(buffer)
}

/// Converts an RGBA image (`width` × `height` pixels, rows top to bottom, straight alpha) into
/// the pixels of a square `wl_shm` buffer in the `argb8888` format: each pixel a little-endian
/// 32-bit value, so its bytes are blue, green, red and alpha, with the colors premultiplied by
/// alpha as Wayland expects. The protocol accepts only square icons, so an image that isn't
/// square is centered on a transparent square.
///
/// Returns the edge of the square and its pixels, or `None` if the image is empty, larger than
/// [`MAX_EDGE`], or `rgba` doesn't hold exactly `width` × `height` pixels.
pub(crate) fn argb8888_square(width: u32, height: u32, rgba: &[u8]) -> Option<(u32, Vec<u8>)> {
    let edge = width.max(height);
    if width == 0 || height == 0 || edge > MAX_EDGE {
        return None;
    }
    let row_len = width as usize * BYTES_PER_PIXEL as usize;
    if rgba.len() != row_len * height as usize {
        return None;
    }
    let edge_len = edge as usize;
    let mut pixels = vec![0; edge_len * edge_len * BYTES_PER_PIXEL as usize];
    let left = (edge - width) as usize / 2;
    let top = (edge - height) as usize / 2;
    for (y, row) in rgba.chunks_exact(row_len).enumerate() {
        for (x, pixel) in row.chunks_exact(BYTES_PER_PIXEL as usize).enumerate() {
            let &[red, green, blue, alpha] = pixel else {
                continue;
            };
            let start = ((top + y) * edge_len + left + x) * BYTES_PER_PIXEL as usize;
            pixels[start..start + BYTES_PER_PIXEL as usize].copy_from_slice(&[
                premultiply(blue, alpha),
                premultiply(green, alpha),
                premultiply(red, alpha),
                alpha,
            ]);
        }
    }
    Some((edge, pixels))
}

/// A color channel multiplied by `alpha`, rounded to the nearest value.
fn premultiply(channel: u8, alpha: u8) -> u8 {
    ((u16::from(channel) * u16::from(alpha) + 127) / 255) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_pixels_are_reordered_to_blue_green_red_alpha() {
        let rgba = [10, 20, 30, 255, 200, 150, 100, 255];
        let (edge, pixels) = argb8888_square(2, 1, &rgba).unwrap();
        assert_eq!(edge, 2);
        // A 2 × 1 image is centered on a 2 × 2 square: its row is the first one, and the second
        // stays transparent.
        assert_eq!(
            pixels,
            [10, 20, 30, 255, 200, 150, 100, 255, 0, 0, 0, 0, 0, 0, 0, 0]
                .chunks(4)
                .flat_map(|p| [p[2], p[1], p[0], p[3]])
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn colors_are_premultiplied_by_alpha() {
        let (_, pixels) = argb8888_square(1, 1, &[255, 128, 0, 128]).unwrap();
        assert_eq!(pixels, [0, 64, 128, 128]);
        let (_, pixels) = argb8888_square(1, 1, &[255, 255, 255, 0]).unwrap();
        assert_eq!(pixels, [0, 0, 0, 0]);
    }

    #[test]
    fn a_tall_image_is_centered_on_a_transparent_square() {
        let white = [255, 255, 255, 255];
        let rgba: Vec<u8> = white.repeat(3);
        let (edge, pixels) = argb8888_square(1, 3, &rgba).unwrap();
        assert_eq!(edge, 3);
        let column = |x: usize| -> Vec<u8> {
            (0..3)
                .flat_map(|y| pixels[(y * 3 + x) * 4..(y * 3 + x) * 4 + 4].to_vec())
                .collect()
        };
        assert_eq!(column(0), [0; 12]);
        assert_eq!(column(1), white.repeat(3));
        assert_eq!(column(2), [0; 12]);
    }

    #[test]
    fn empty_oversized_and_inconsistent_images_are_left_out() {
        assert_eq!(argb8888_square(0, 0, &[]), None);
        assert_eq!(argb8888_square(0, 1, &[]), None);
        let edge = MAX_EDGE + 1;
        assert_eq!(argb8888_square(edge, 1, &vec![0; edge as usize * 4]), None);
        assert_eq!(argb8888_square(2, 2, &[0; 12]), None);
    }
}
