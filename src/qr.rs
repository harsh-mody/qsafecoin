//! QR codes for payment requests: render to the terminal or a PNG, and read them back from an image.
use crate::error::{Error, Result};
use image::{GrayImage, Luma};
use qrcode::render::unicode::Dense1x2;
use qrcode::{Color, EcLevel, QrCode};
use std::path::Path;

const SCALE: usize = 8; // pixels per module in saved images
const QUIET: usize = 4; // quiet-zone width in modules (the QR standard asks for 4)

fn encode(data: &str) -> Result<QrCode> {
    QrCode::with_error_correction_level(data, EcLevel::M)
        .map_err(|_| Error::Usage("payload is too long for a QR code".into()))
}

/// Half-block rendering for a terminal: dark modules on a light background, as phones expect.
pub fn terminal(data: &str) -> Result<String> {
    Ok(encode(data)?
        .render::<Dense1x2>()
        .dark_color(Dense1x2::Light)
        .light_color(Dense1x2::Dark)
        .quiet_zone(true)
        .build())
}

pub fn save_png(data: &str, path: &Path) -> Result<()> {
    let code = encode(data)?;
    let w = code.width();
    let side = ((w + 2 * QUIET) * SCALE) as u32;
    let mut img = GrayImage::from_pixel(side, side, Luma([255]));
    for (i, c) in code.to_colors().into_iter().enumerate() {
        if c == Color::Dark {
            let (x0, y0) = (((i % w) + QUIET) * SCALE, ((i / w) + QUIET) * SCALE);
            for y in y0..y0 + SCALE {
                for x in x0..x0 + SCALE {
                    img.put_pixel(x as u32, y as u32, Luma([0]));
                }
            }
        }
    }
    img.save(path).map_err(|e| Error::Io(e.to_string()))
}

/// Read the first QR code found in an image file (PNG or JPEG, e.g. a phone screenshot).
pub fn decode_file(path: &Path) -> Result<String> {
    let img =
        image::open(path).map_err(|e| Error::Usage(format!("cannot read image {}: {e}", path.display())))?.into_luma8();
    let mut prepared = rqrr::PreparedImage::prepare(img);
    let grids = prepared.detect_grids();
    let grid = grids.first().ok_or_else(|| Error::Usage("no QR code found in the image".into()))?;
    let (_, content) = grid.decode().map_err(|e| Error::Usage(format!("the QR code is damaged or unreadable: {e}")))?;
    Ok(content)
}
