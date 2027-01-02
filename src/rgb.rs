//! Pictures as R, G and B, and as they are shown: for the files that frame writes, and for
//! pictures that are laid over others.

use crate::decimal::Dec;
use crate::h264::{ColorInfo, DecodedFrame};
use crate::movie::{Movie, Shown, Timeline};
use crate::mux::compose;
use crate::picture;
use crate::probe::picture::{shown as shown_as, Turn};
use crate::reshape::Orientation;
use crate::{unsupported, video, PErr, R};

/// The picture that a movie shows at a time.
pub struct Picture {
    /// As it is stored.
    pub frame: DecodedFrame,
    pub shown: Shown,
    pub backend_id: String,
    pub codec_name: &'static str,
    /// The composition time of its sample, which the decoder has to return.
    pub wanted: i64,
    /// As it is shown: R, G and B of each pixel, and how opaque it is if there are four channels.
    pub size: (usize, usize),
    pub pixels: Vec<u8>,
    pub channels: usize,
    pub orientation: Orientation,
    pub turn: Option<Turn>,
    pub display: (u32, u32),
}

/// Decode the picture that the track `index` shows at `time`.
pub fn picture_at(movie: &Movie, index: usize, line: &Timeline, time: &Dec) -> R<Picture> {
    let track = &movie.tracks[index];
    let shown = line.picture_at(time).ok_or_else(picture::nothing_shown)?;
    let config = picture::configuration(movie, track, shown.sample)?;
    let samples = picture::samples_for(movie, track, shown.sample, picture::Units::of(&config)?)?;
    let units = samples.iter().map(|(_, sample)| picture::access_unit(movie, sample));
    let (backend_id, frame) = video::decode_last(&config, units, track.timescale)?;
    let sample = track.samples.range(shown.sample..shown.sample + 1).next();
    let wanted = sample.as_ref().map_or(0, |sample| sample.composition());
    if frame.source_index as usize != samples.len() - 1 || frame.pts != wanted {
        let message = "the backend returned another picture than the requested one";
        return Err(PErr::new("verification_failed", "mismatch", message));
    }

    let colors = Colors::of(&picture::shown_colors(movie, index, frame.color)?)?;
    if colors.is_rgb && frame.places != (1, 1) {
        return Err(unsupported("unsupported_color_matrix", "the pictures are R, G and B, but have not all of them for each pixel"));
    }
    let stated = movie.describe(index, sample.map_or(0, |sample| sample.entry as usize))?;
    let (display, turn) = shown_as((frame.width, frame.height), stated.pixel, movie.display(index));
    let orientation = orientation(movie, index, turn)?;
    let (pixels, channels) = pixels_of(&frame, &colors);
    let (size, pixels) = upright(pixels, channels, (frame.width as usize, frame.height as usize), orientation);
    Ok(Picture { frame, shown, backend_id, codec_name: config.codec_name(), wanted, size, pixels, channels, orientation, turn, display })
}

/// How the pictures of the track `index` have to be turned to be seen as they are meant.
pub fn orientation(movie: &Movie, index: usize, turn: Option<Turn>) -> R<Orientation> {
    // A matrix that leaves nothing of the pictures says nothing, as in convert.
    if compose::area_of(movie, index).is_none() {
        return Ok(Orientation::UPRIGHT);
    }
    let quarters = turn.map(|turn| (turn, (turn.rotation / 90.0).round())).filter(|(turn, quarters)| (turn.rotation - 90.0 * quarters).abs() < 1e-3);
    let Some((turn, quarters)) = quarters else {
        return Err(unsupported("unsupported_format", "the file turns the pictures by another angle than 90, 180 or 270 degrees"));
    };
    let mirrored = if turn.mirrored { Orientation::MIRRORED } else { Orientation::UPRIGHT };
    Ok(mirrored.then(Orientation::quarters(quarters as u32)))
}


/// How the samples of a picture become R, G and B (frame specification §6), in 256ths.
pub struct Colors {
    black: i32,
    luma: i32,
    /// Cr in R, Cb and Cr in G, and Cb in B.
    chroma: [i32; 4],
    /// The planes are G, B and R (matrix 0 of Rec. ITU-T H.273).
    pub is_rgb: bool,
}

impl Colors {
    pub fn of(color: &ColorInfo) -> R<Colors> {
        // PQ and HLG of Rec. ITU-R BT.2100. Nothing in the written file would say so, and it
        // would be shown with wrong colours.
        if matches!(color.transfer_characteristics, Some(16 | 18)) {
            return Err(unsupported("unsupported_format", "the picture has a high dynamic range (PQ or HLG), which is not converted yet"));
        }
        let is_709 = match color.matrix_coefficients {
            Some(0 | 1) => true,
            None | Some(2) | Some(5) | Some(6) => false,
            _ => return Err(PErr::new("unsupported_format", "unsupported_color_matrix", "unsupported matrix")),
        };
        let (black, luma) = if color.full_range { (0, 256) } else { (16, 298) };
        let chroma = match (color.full_range, is_709) {
            (false, false) => [409, -100, -208, 516],
            (false, true) => [459, -55, -136, 541],
            (true, false) => [359, -88, -183, 454],
            (true, true) => [403, -48, -120, 475],
        };
        Ok(Colors { black, luma, chroma, is_rgb: color.matrix_coefficients == Some(0) })
    }

    /// 16 pixels next to each other. No product exceeds 541 * 255, so that
    /// nothing wraps around; written this way, the compiler works on several
    /// pixels at once. There are 8 or 16 samples of each colour for them.
    #[inline(always)]
    pub fn pixels<const N: usize>(&self, y: &[u8; 16], cb: &[u8; N], cr: &[u8; N]) -> [u8; 48] {
        let [cr_in_r, cb_in_g, cr_in_g, cb_in_b] = self.chroma;
        let mut rgb = [[0u8; 16]; 3];
        let mut added = [[0i32; 16]; 3];
        for i in 0..N {
            let (cb, cr) = ((cb[i] as i32).wrapping_sub(128), (cr[i] as i32).wrapping_sub(128));
            let r = cr_in_r.wrapping_mul(cr).wrapping_add(128);
            let g = cb_in_g.wrapping_mul(cb).wrapping_add(cr_in_g.wrapping_mul(cr)).wrapping_add(128);
            let b = cb_in_b.wrapping_mul(cb).wrapping_add(128);
            for (row, value) in added.iter_mut().zip([r, g, b]) {
                row[16 / N * i..][..16 / N].fill(value);
            }
        }
        for (row, added) in rgb.iter_mut().zip(&added) {
            for i in 0..16 {
                let luma = self.luma.wrapping_mul((y[i] as i32).wrapping_sub(self.black));
                row[i] = (luma.wrapping_add(added[i]) >> 8).clamp(0, 255) as u8;
            }
        }
        let mut out = [0u8; 48];
        for (i, pixel) in out.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            *pixel = [rgb[0][i & 15], rgb[1][i & 15], rgb[2][i & 15]];
        }
        out
    }
}

/// R, G and B of each pixel, and how opaque it is if the picture is transparent in parts. With
/// the number of values for a pixel.
fn pixels_of(frame: &DecodedFrame, colors: &Colors) -> (Vec<u8>, usize) {
    let rgb = rows_of(frame, colors);
    let Some(alpha) = &frame.alpha else { return (rgb, 3) };
    let pixels = rgb.as_chunks::<3>().0.iter().zip(alpha).flat_map(|(&[r, g, b], &a)| [r, g, b, a]);
    (pixels.collect(), 4)
}

/// R, G, B and how opaque it is, of each pixel.
pub fn rgba_of(frame: &DecodedFrame, colors: &Colors) -> Vec<u8> {
    match pixels_of(frame, colors) {
        (pixels, 4) => pixels,
        (pixels, _) => pixels.as_chunks::<3>().0.iter().flat_map(|&[r, g, b]| [r, g, b, 255]).collect(),
    }
}

/// R, G and B of each pixel, row by row.
pub fn rows_of(frame: &DecodedFrame, colors: &Colors) -> Vec<u8> {
    /// The samples from `at` on. Behind the end, zeros follow.
    fn some<const N: usize>(row: &[u8], at: usize) -> [u8; N] {
        let rest = &row[at.min(row.len())..];
        rest.first_chunk().copied().unwrap_or_else(|| {
            let mut samples = [0; N];
            samples[..rest.len()].copy_from_slice(rest);
            samples
        })
    }
    let (width, height) = (frame.width as usize, frame.height as usize);
    let (across, down) = (frame.places.0 as usize, frame.places.1 as usize);
    let row_of = |plane: usize, y: usize, width: usize| {
        let plane = &frame.planes[plane];
        let begin = y * plane.stride as usize;
        &plane.data[begin..begin + width]
    };
    let mut rows = vec![0u8; height * width * 3];
    for (y, row) in rows.chunks_exact_mut(width * 3).enumerate() {
        let luma = row_of(0, y, width);
        // The rows of colour belong to the two fields in turn, like those of luma.
        let of_field = 2 * (y / 4) + y % 2;
        let at = match frame.is_interlaced {
            _ if down == 1 => y,
            true if of_field < height.div_ceil(2) => of_field,
            true => of_field.saturating_sub(2).min(height.div_ceil(2) - 1),
            false => y / 2,
        };
        let (cb, cr) = (row_of(1, at, width.div_ceil(across)), row_of(2, at, width.div_ceil(across)));
        if colors.is_rgb {
            let value = |sample: u8| ((colors.luma * (sample as i32 - colors.black) + 128) >> 8).clamp(0, 255) as u8;
            for (x, pixel) in row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                *pixel = [value(cr[x / across]), value(luma[x]), value(cb[x / across])];
            }
            continue;
        }
        for (i, pixels) in row.chunks_mut(48).enumerate() {
            let rgb = match across {
                1 => colors.pixels::<16>(&some(luma, 16 * i), &some(cb, 16 * i), &some(cr, 16 * i)),
                _ => colors.pixels::<8>(&some(luma, 16 * i), &some(cb, 8 * i), &some(cr, 8 * i)),
            };
            pixels.copy_from_slice(&rgb[..pixels.len()]);
        }
    }
    rows
}

/// The size and the pixels as they are shown.
fn upright(pixels: Vec<u8>, channels: usize, size: (usize, usize), orientation: Orientation) -> ((usize, usize), Vec<u8>) {
    fn turned<const N: usize>(pixels: &[u8], width: usize, orientation: Orientation) -> Vec<u8> {
        orientation.apply(pixels.as_chunks::<N>().0.to_vec(), width).into_flattened()
    }
    let pixels = match channels {
        _ if orientation == Orientation::UPRIGHT => pixels,
        3 => turned::<3>(&pixels, size.0, orientation),
        _ => turned::<4>(&pixels, size.0, orientation),
    };
    (orientation.size(size), pixels)
}
