//! Minimal PNG reading and resampling, for deriving app icon sizes from a
//! single 1024-pt icon as actool does. Decodes 8-bit gray, gray+alpha, RGB,
//! RGBA and palette images (non-interlaced) to RGBA; encodes through
//! `sabled::codec`.

pub struct Image {
    pub width: usize,
    pub height: usize,
    /// RGBA8, tightly packed.
    pub rgba: Vec<u8>,
}

fn be32(d: &[u8], o: usize) -> u32 {
    u32::from_be_bytes(d[o..o + 4].try_into().unwrap())
}

pub fn decode(data: &[u8]) -> Result<Image, String> {
    if data.len() < 8 || &data[..8] != b"\x89PNG\r\n\x1a\n" {
        return Err("not a PNG".into());
    }
    let (mut width, mut height, mut depth, mut ctype, mut interlace) = (0, 0, 0, 0, 0);
    let mut idat = Vec::new();
    let mut palette: Vec<[u8; 3]> = Vec::new();
    let mut trns: Vec<u8> = Vec::new();
    let mut p = 8;
    while p + 8 <= data.len() {
        let len = be32(data, p) as usize;
        let kind = &data[p + 4..p + 8];
        let body = data.get(p + 8..p + 8 + len).ok_or("truncated PNG")?;
        match kind {
            b"IHDR" => {
                width = be32(body, 0) as usize;
                height = be32(body, 4) as usize;
                depth = body[8];
                ctype = body[9];
                interlace = body[12];
            }
            b"PLTE" => palette = body.chunks(3).map(|c| [c[0], c[1], c[2]]).collect(),
            b"tRNS" => trns = body.to_vec(),
            b"IDAT" => idat.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
        p += 12 + len;
    }
    if depth != 8 || interlace != 0 {
        return Err(format!(
            "PNG with bit depth {depth}{} is not supported",
            if interlace != 0 { ", interlaced" } else { "" }
        ));
    }
    let channels = match ctype {
        0 => 1,
        2 => 3,
        3 => 1,
        4 => 2,
        6 => 4,
        _ => return Err(format!("PNG colour type {ctype} is not supported")),
    };
    if idat.len() < 2 {
        return Err("PNG has no image data".into());
    }
    let raw = sabled::codec::inflate(&idat[2..], (width * channels + 1) * height + 16)?;
    let stride = width * channels;
    if raw.len() < (stride + 1) * height {
        return Err("PNG image data is short".into());
    }
    let mut pixels = vec![0u8; stride * height];
    let mut prev = vec![0u8; stride];
    for y in 0..height {
        let filter = raw[y * (stride + 1)];
        let line = &raw[y * (stride + 1) + 1..(y + 1) * (stride + 1)];
        let mut cur = vec![0u8; stride];
        for x in 0..stride {
            let a = if x >= channels {
                cur[x - channels] as i32
            } else {
                0
            };
            let b = prev[x] as i32;
            let c = if x >= channels {
                prev[x - channels] as i32
            } else {
                0
            };
            let pred = match filter {
                0 => 0,
                1 => a,
                2 => b,
                3 => (a + b) / 2,
                4 => {
                    let pp = a + b - c;
                    let (pa, pb, pc) = ((pp - a).abs(), (pp - b).abs(), (pp - c).abs());
                    if pa <= pb && pa <= pc {
                        a
                    } else if pb <= pc {
                        b
                    } else {
                        c
                    }
                }
                _ => return Err(format!("bad PNG filter {filter}")),
            };
            cur[x] = line[x].wrapping_add(pred as u8);
        }
        pixels[y * stride..(y + 1) * stride].copy_from_slice(&cur);
        prev = cur;
    }
    let mut rgba = vec![0u8; width * height * 4];
    for i in 0..width * height {
        let px = &pixels[i * channels..(i + 1) * channels];
        let out = match ctype {
            0 => [px[0], px[0], px[0], 255],
            2 => [px[0], px[1], px[2], 255],
            3 => {
                let c = palette.get(px[0] as usize).copied().unwrap_or([0, 0, 0]);
                [c[0], c[1], c[2], *trns.get(px[0] as usize).unwrap_or(&255)]
            }
            4 => [px[0], px[0], px[0], px[1]],
            _ => [px[0], px[1], px[2], px[3]],
        };
        rgba[i * 4..i * 4 + 4].copy_from_slice(&out);
    }
    Ok(Image {
        width,
        height,
        rgba,
    })
}

/// Area-averaging resample to `w`×`h` (premultiplied, for downscaling).
pub fn resize(img: &Image, w: usize, h: usize) -> Image {
    let mut out = vec![0u8; w * h * 4];
    let sx = img.width as f64 / w as f64;
    let sy = img.height as f64 / h as f64;
    for y in 0..h {
        let y0 = y as f64 * sy;
        let y1 = y0 + sy;
        for x in 0..w {
            let x0 = x as f64 * sx;
            let x1 = x0 + sx;
            let mut acc = [0f64; 4];
            let mut total = 0f64;
            let mut yy = y0.floor() as usize;
            while (yy as f64) < y1 && yy < img.height {
                let wy = (y1.min(yy as f64 + 1.0) - y0.max(yy as f64)).max(0.0);
                let mut xx = x0.floor() as usize;
                while (xx as f64) < x1 && xx < img.width {
                    let wx = (x1.min(xx as f64 + 1.0) - x0.max(xx as f64)).max(0.0);
                    let wgt = wx * wy;
                    let p = &img.rgba[(yy * img.width + xx) * 4..(yy * img.width + xx) * 4 + 4];
                    let a = p[3] as f64 / 255.0;
                    acc[0] += p[0] as f64 * a * wgt;
                    acc[1] += p[1] as f64 * a * wgt;
                    acc[2] += p[2] as f64 * a * wgt;
                    acc[3] += a * wgt;
                    total += wgt;
                    xx += 1;
                }
                yy += 1;
            }
            let o = (y * w + x) * 4;
            if acc[3] > 0.0 {
                for c in 0..3 {
                    out[o + c] = (acc[c] / acc[3]).round().clamp(0.0, 255.0) as u8;
                }
            }
            out[o + 3] = (acc[3] / total.max(1e-9) * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    Image {
        width: w,
        height: h,
        rgba: out,
    }
}

pub fn encode(img: &Image) -> Vec<u8> {
    let mut bgra = img.rgba.clone();
    for p in bgra.chunks_mut(4) {
        p.swap(0, 2);
    }
    sabled::codec::png_from_bgra(&bgra, img.width, img.height)
}

#[cfg(test)]
mod tests {
    #[test]
    fn round_trip_and_resize() {
        let img = super::Image {
            width: 4,
            height: 4,
            rgba: (0..64)
                .map(|i| if i % 4 == 3 { 255 } else { (i * 4) as u8 })
                .collect(),
        };
        let png = super::encode(&img);
        let back = super::decode(&png).unwrap();
        assert_eq!(back.rgba, img.rgba);
        let small = super::resize(&back, 2, 2);
        assert_eq!(small.width, 2);
        assert_eq!(small.rgba[3], 255);
    }
}
