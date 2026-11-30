//! Tile updates for live streams: send only the parts of an image that
//! changed since the client's copy, as small JPEGs in one binary message.
//!
//! Message (little endian):
//!   b"SBT1", u16 image width, u16 image height, u32 frame number (low 32 bits),
//!   u16 rectangle count, then per rectangle u16 x, y, w, h and u32 byte
//!   length, then the rectangles' JPEG bytes in order.
//! The first message of a stream covers the whole image. Rectangles sit on a
//! 16-pixel grid (JPEG's 4:2:0 block), so patches have no seams.
use crate::codec;
use crate::frame::PxRect;

pub const TILE: usize = 16;
pub const MAGIC: &[u8; 4] = b"SBT1";
/// Above this many rectangles, or this share of the image, send it whole.
const MAX_RECTS: usize = 24;
const WHOLE_SHARE: f64 = 0.5;

/// What the client has, so the next image can be sent as a difference.
pub struct Tiles {
    pub w: usize,
    pub h: usize,
    last: Vec<u8>,
}

impl Tiles {
    pub fn new(w: usize, h: usize) -> Tiles {
        Tiles {
            w,
            h,
            last: Vec::new(),
        }
    }

    /// The rectangles of `img` that differ from the client's copy (which is
    /// then brought up to date). `hint` limits the search to a region known
    /// to hold every change; None searches the whole image. Empty when
    /// nothing changed.
    pub fn changes(&mut self, img: &[u8], hint: Option<PxRect>) -> Vec<PxRect> {
        let whole = PxRect {
            x0: 0,
            y0: 0,
            x1: self.w,
            y1: self.h,
        };
        if self.last.len() != img.len() {
            self.last = img.to_vec();
            return vec![whole];
        }
        let hint = hint.unwrap_or(whole);
        let (tw, th) = (self.w.div_ceil(TILE), self.h.div_ceil(TILE));
        let (tx0, tx1) = (hint.x0 / TILE, hint.x1.div_ceil(TILE).min(tw));
        let (ty0, ty1) = (hint.y0 / TILE, hint.y1.div_ceil(TILE).min(th));
        let row = self.w * 4;
        // runs of changed tiles per tile row: (ty, tx_start, tx_end)
        let mut runs: Vec<(usize, usize, usize)> = Vec::new();
        for ty in ty0..ty1 {
            let (y0, y1) = (ty * TILE, ((ty + 1) * TILE).min(self.h));
            let mut start: Option<usize> = None;
            for tx in tx0..=tx1 {
                let changed = tx < tx1 && {
                    let (x0, x1) = (tx * TILE * 4, ((tx + 1) * TILE).min(self.w) * 4);
                    (y0..y1).any(|y| {
                        img[y * row + x0..y * row + x1] != self.last[y * row + x0..y * row + x1]
                    })
                };
                match (changed, start) {
                    (true, None) => start = Some(tx),
                    (false, Some(s)) => {
                        runs.push((ty, s, tx));
                        start = None;
                    }
                    _ => {}
                }
            }
        }
        if runs.is_empty() {
            return Vec::new();
        }
        // merge runs with the same columns in consecutive tile rows
        let mut rects: Vec<PxRect> = Vec::new();
        let mut open: Vec<(usize, usize, usize, usize)> = Vec::new(); // (tx0, tx1, ty0, ty_end)
        for (ty, a, b) in runs {
            if let Some(o) = open.iter_mut().find(|o| o.0 == a && o.1 == b && o.3 == ty) {
                o.3 = ty + 1;
            } else {
                open.push((a, b, ty, ty + 1));
            }
        }
        for (a, b, c, d) in open {
            rects.push(PxRect {
                x0: a * TILE,
                y0: c * TILE,
                x1: (b * TILE).min(self.w),
                y1: (d * TILE).min(self.h),
            });
        }
        let area: usize = rects.iter().map(|r| (r.x1 - r.x0) * (r.y1 - r.y0)).sum();
        if rects.len() > MAX_RECTS || area as f64 > WHOLE_SHARE * (self.w * self.h) as f64 {
            self.last.copy_from_slice(img);
            return vec![whole];
        }
        for r in &rects {
            for y in r.y0..r.y1 {
                self.last[y * row + r.x0 * 4..y * row + r.x1 * 4]
                    .copy_from_slice(&img[y * row + r.x0 * 4..y * row + r.x1 * 4]);
            }
        }
        rects
    }
}

/// Encode a tile message for `rects` of `img` (`w` x `h` BGRA, opaque).
pub fn message(
    img: &[u8],
    w: usize,
    h: usize,
    rects: &[PxRect],
    frame: u64,
    quality: u8,
) -> Vec<u8> {
    let mut head = Vec::with_capacity(14 + rects.len() * 12);
    head.extend_from_slice(MAGIC);
    head.extend_from_slice(&(w as u16).to_le_bytes());
    head.extend_from_slice(&(h as u16).to_le_bytes());
    head.extend_from_slice(&(frame as u32).to_le_bytes());
    head.extend_from_slice(&(rects.len() as u16).to_le_bytes());
    let mut body = Vec::new();
    let mut sub = Vec::new();
    for r in rects {
        let (rw, rh) = (r.x1 - r.x0, r.y1 - r.y0);
        sub.clear();
        for y in r.y0..r.y1 {
            sub.extend_from_slice(&img[(y * w + r.x0) * 4..(y * w + r.x1) * 4]);
        }
        let jpeg = codec::jpeg_from_bgra(&sub, rw, rh, quality);
        for v in [r.x0, r.y0, rw, rh] {
            head.extend_from_slice(&(v as u16).to_le_bytes());
        }
        head.extend_from_slice(&(jpeg.len() as u32).to_le_bytes());
        body.extend_from_slice(&jpeg);
    }
    head.extend_from_slice(&body);
    head
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_whole_then_only_changes() {
        let (w, h) = (100, 70);
        let mut img = vec![0u8; w * h * 4];
        let mut t = Tiles::new(w, h);
        assert_eq!(
            t.changes(&img, None),
            vec![PxRect {
                x0: 0,
                y0: 0,
                x1: 100,
                y1: 70
            }]
        );
        assert!(t.changes(&img, None).is_empty(), "nothing changed");
        // one pixel at (40, 20) and one at (99, 69)
        img[(20 * w + 40) * 4] = 9;
        img[(69 * w + 99) * 4] = 9;
        let r = t.changes(&img, None);
        assert_eq!(
            r,
            vec![
                PxRect {
                    x0: 32,
                    y0: 16,
                    x1: 48,
                    y1: 32
                },
                PxRect {
                    x0: 96,
                    y0: 64,
                    x1: 100,
                    y1: 70
                }
            ]
        );
        assert!(t.changes(&img, None).is_empty());
        // a 3-tile-tall column merges into one rect
        for y in 0..48 {
            img[(y * w + 5) * 4 + 1] = 7;
        }
        assert_eq!(
            t.changes(
                &img,
                Some(PxRect {
                    x0: 0,
                    y0: 0,
                    x1: 10,
                    y1: 48
                })
            ),
            vec![PxRect {
                x0: 0,
                y0: 0,
                x1: 16,
                y1: 48
            }]
        );
        // most of the image: sent whole
        for p in img.iter_mut() {
            *p = 1;
        }
        assert_eq!(t.changes(&img, None).len(), 1);
        let m = message(
            &img,
            w,
            h,
            &[PxRect {
                x0: 0,
                y0: 0,
                x1: 16,
                y1: 16,
            }],
            5,
            70,
        );
        assert_eq!(&m[..4], MAGIC);
        assert_eq!(u16::from_le_bytes([m[12], m[13]]), 1);
        let len = u32::from_le_bytes(m[22..26].try_into().unwrap()) as usize;
        assert_eq!(m.len(), 26 + len);
        assert_eq!(&m[26..28], &[0xff, 0xd8]);
    }
}
