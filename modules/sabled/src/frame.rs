//! Original device-frame art: a phone or tablet drawn around a screen,
//! generated from a device type's real numbers (screen size, scale, corner
//! radius, Dynamic Island / notch / home button, idiom). No Apple artwork is
//! used or needed. The same geometry renders as SVG (for viewers and the lab's
//! grid video) and rasterizes in-process around a screenshot, with optional
//! touch circles like the Simulator's "Show Touches".
//!
//! Units are points. `compose` renders at `k` pixels per point.
use crate::json::Json;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Idiom {
    Phone,
    Pad,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cutout {
    None,
    DynamicIsland,
    Notch,
}

/// What a device type says about its hardware.
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceSpec {
    pub name: String,
    pub idiom: Idiom,
    /// Screen in points, and device pixels per point.
    pub width: f64,
    pub height: f64,
    pub scale: f64,
    /// Display corner radius in points (0: square corners).
    pub corner_radius: f64,
    pub home_button: bool,
    pub cutout: Cutout,
    /// A Camera Control button on the right side (iPhone 16 and later, not "e").
    pub camera_control: bool,
}

fn find_num(v: &Json, key: &str) -> Option<f64> {
    match v {
        Json::Obj(m) => v
            .num(key)
            .or_else(|| m.values().find_map(|c| find_num(c, key))),
        Json::Arr(a) => a.iter().find_map(|c| find_num(c, key)),
        _ => None,
    }
}

impl DeviceSpec {
    /// From a device type's capabilities.plist (parsed) and its name.
    pub fn from_capabilities(name: &str, caps: &Json) -> Option<DeviceSpec> {
        let c = caps.get("capabilities").unwrap_or(caps);
        let w = find_num(c, "main-screen-width").or_else(|| find_num(c, "width"))?;
        let h = find_num(c, "main-screen-height").or_else(|| find_num(c, "height"))?;
        let s = find_num(c, "main-screen-scale")
            .or_else(|| find_num(c, "scale"))
            .unwrap_or(2.0)
            .max(1.0);
        let idiom = match find_str(c, "ArtworkDeviceIdiom").as_deref() {
            Some("pad") => Idiom::Pad,
            _ if name.starts_with("iPad") => Idiom::Pad,
            _ => Idiom::Phone,
        };
        let radius = find_num(c, "cornerRadiusUL")
            .or_else(|| find_num(c, "DeviceCornerRadius"))
            .unwrap_or(0.0);
        let home_button = find_num(c, "HomeButtonType") == Some(1.0);
        let island = matches!(c.get("DeviceSupportsDynamicIsland"), Some(Json::Bool(true)));
        let cutout = if island {
            Cutout::DynamicIsland
        } else if idiom == Idiom::Phone && !home_button && radius > 0.0 {
            Cutout::Notch
        } else {
            Cutout::None
        };
        // Screens UIKit renders larger than the panel and scales down: the
        // capabilities give the panel; apps see the logical size.
        let (w, h) = match (w as u32, h as u32, s as u32) {
            (1080, 1920, 3) => (1242.0, 2208.0), // 6/7/8 Plus: 414x736 pt
            (1080, 2340, 3) => (1125.0, 2436.0), // 12/13 mini: 375x812 pt
            _ => (w, h),
        };
        Some(DeviceSpec {
            name: name.to_string(),
            idiom,
            width: w / s,
            height: h / s,
            scale: s,
            corner_radius: radius,
            home_button,
            cutout,
            camera_control: idiom == Idiom::Phone && camera_control_model(name),
        })
    }

    /// A plain modern phone around a `width` x `height` point screen (Sable's
    /// own profile screen has no device type).
    pub fn generic(name: &str, width: f64, height: f64, corner_radius: f64) -> DeviceSpec {
        DeviceSpec {
            name: name.to_string(),
            idiom: Idiom::Phone,
            width,
            height,
            scale: 1.0,
            corner_radius,
            home_button: false,
            cutout: Cutout::None,
            camera_control: false,
        }
    }

    pub fn json(&self) -> Json {
        Json::obj()
            .set("name", self.name.as_str())
            .set(
                "idiom",
                if self.idiom == Idiom::Pad {
                    "pad"
                } else {
                    "phone"
                },
            )
            .set("width", self.width)
            .set("height", self.height)
            .set("scale", self.scale)
            .set("corner_radius", self.corner_radius)
            .set("home_button", self.home_button)
            .set(
                "cutout",
                match self.cutout {
                    Cutout::None => "none",
                    Cutout::DynamicIsland => "dynamic_island",
                    Cutout::Notch => "notch",
                },
            )
    }
}

fn find_str(v: &Json, key: &str) -> Option<String> {
    match v {
        Json::Obj(m) => v
            .str(key)
            .map(str::to_string)
            .or_else(|| m.values().find_map(|c| find_str(c, key))),
        Json::Arr(a) => a.iter().find_map(|c| find_str(c, key)),
        _ => None,
    }
}

/// iPhone 16 and later have Camera Control, except the "e" models.
fn camera_control_model(name: &str) -> bool {
    let rest = match name.strip_prefix("iPhone ") {
        Some(r) => r,
        None => return false,
    };
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    let model = rest.split_whitespace().next().unwrap_or("");
    digits.parse::<u32>().is_ok_and(|n| n >= 16) && !model.ends_with('e')
}

/// Where everything goes, in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    /// The whole drawing.
    pub width: f64,
    pub height: f64,
    /// The screen inside it.
    pub screen_x: f64,
    pub screen_y: f64,
    pub screen_radius: f64,
    /// The device body.
    pub body_x: f64,
    pub body_y: f64,
    pub body_w: f64,
    pub body_h: f64,
    pub body_radius: f64,
    pub band: f64,
}

const MARGIN: f64 = 8.0;
const BAND: f64 = 3.5;

pub fn layout(d: &DeviceSpec) -> Layout {
    let (side, top, bottom) = match (d.idiom, d.home_button) {
        (Idiom::Phone, false) => (10.0, 10.0, 10.0),
        (Idiom::Phone, true) => (14.0, 76.0, 76.0),
        (Idiom::Pad, false) => (20.0, 20.0, 20.0),
        (Idiom::Pad, true) => (26.0, 64.0, 64.0),
    };
    let body_w = d.width + 2.0 * (side + BAND);
    let body_h = d.height + top + bottom + 2.0 * BAND;
    let body_radius = if d.corner_radius > 0.0 {
        d.corner_radius + side + BAND
    } else if d.idiom == Idiom::Phone {
        56.0
    } else {
        24.0
    };
    Layout {
        width: body_w + 2.0 * MARGIN,
        height: body_h + 2.0 * MARGIN,
        body_x: MARGIN,
        body_y: MARGIN,
        body_w,
        body_h,
        body_radius,
        band: BAND,
        screen_x: MARGIN + BAND + side,
        screen_y: MARGIN + BAND + top,
        screen_radius: d.corner_radius,
    }
}

/// A rounded rectangle (x, y, w, h, radius).
#[derive(Clone, Copy, Debug)]
pub struct RRect(pub f64, pub f64, pub f64, pub f64, pub f64);

/// Colors: straight RGBA.
pub type Rgba = [u8; 4];

pub enum Shape {
    Rect(RRect, Rgba),
    Ring {
        cx: f64,
        cy: f64,
        r: f64,
        width: f64,
        color: Rgba,
    },
}

const METAL: Rgba = [0x5a, 0x5a, 0x5e, 255];
const METAL_EDGE: Rgba = [0x2c, 0x2c, 0x2e, 255];
const BEZEL: Rgba = [0x08, 0x08, 0x0a, 255];
const BUTTON: Rgba = [0x48, 0x48, 0x4c, 255];
const CUTOUT: Rgba = [0, 0, 0, 255];

/// Everything outside the screen, back to front (the screen and its cutout
/// are drawn by the caller: `screen_rect`, then `cutout_shapes`).
pub fn body_shapes(d: &DeviceSpec, l: &Layout) -> Vec<Shape> {
    let mut v = Vec::new();
    let (bx, by, bw, bh, br) = (l.body_x, l.body_y, l.body_w, l.body_h, l.body_radius);
    let k = d.height / 874.0;
    // side buttons, behind the body so only their outer edge shows
    let btn = |v: &mut Vec<Shape>, left: bool, y0: f64, len: f64| {
        let x = if left { bx - 3.0 } else { bx + bw - 3.0 };
        v.push(Shape::Rect(RRect(x, by + y0, 6.0, len, 2.0), BUTTON));
    };
    match d.idiom {
        Idiom::Phone => {
            btn(&mut v, true, 120.0 * k, 30.0 * k);
            btn(&mut v, true, 190.0 * k, 58.0 * k);
            btn(&mut v, true, 262.0 * k, 58.0 * k);
            btn(&mut v, false, 215.0 * k, 92.0 * k);
            if d.camera_control {
                btn(&mut v, false, 560.0 * k, 54.0 * k);
            }
        }
        Idiom::Pad => {
            // top button on the top edge, volume on the right edge
            v.push(Shape::Rect(
                RRect(bx + bw - 120.0, by - 3.0, 52.0, 6.0, 2.0),
                BUTTON,
            ));
            btn(&mut v, false, 70.0, 52.0);
            btn(&mut v, false, 134.0, 52.0);
        }
    }
    v.push(Shape::Rect(RRect(bx, by, bw, bh, br), METAL_EDGE));
    v.push(Shape::Rect(
        RRect(bx + 0.8, by + 0.8, bw - 1.6, bh - 1.6, br - 0.8),
        METAL,
    ));
    v.push(Shape::Rect(
        RRect(
            bx + l.band,
            by + l.band,
            bw - 2.0 * l.band,
            bh - 2.0 * l.band,
            br - l.band,
        ),
        BEZEL,
    ));
    if d.home_button {
        let cx = bx + bw / 2.0;
        let bottom_bezel_mid =
            l.screen_y + d.height + (by + bh - l.band - (l.screen_y + d.height)) / 2.0;
        let r = if d.idiom == Idiom::Phone { 26.0 } else { 22.0 };
        v.push(Shape::Ring {
            cx,
            cy: bottom_bezel_mid,
            r,
            width: 2.5,
            color: [0x3a, 0x3a, 0x3c, 255],
        });
        // earpiece / camera above the screen
        let top_mid = by + l.band + (l.screen_y - by - l.band) / 2.0;
        if d.idiom == Idiom::Phone {
            v.push(Shape::Rect(
                RRect(cx - 24.0, top_mid - 3.0, 48.0, 6.0, 3.0),
                [0x22, 0x22, 0x24, 255],
            ));
        }
        v.push(Shape::Ring {
            cx: cx - if d.idiom == Idiom::Phone { 44.0 } else { 0.0 },
            cy: top_mid,
            r: 3.5,
            width: 3.5,
            color: [0x1c, 0x1c, 0x24, 255],
        });
    }
    v
}

/// The Dynamic Island or notch, drawn over the screen.
pub fn cutout_shapes(d: &DeviceSpec, l: &Layout) -> Vec<Shape> {
    let cx = l.screen_x + d.width / 2.0;
    match d.cutout {
        Cutout::None => vec![],
        Cutout::DynamicIsland => {
            let (w, h) = (125.0, 37.0);
            vec![Shape::Rect(
                RRect(cx - w / 2.0, l.screen_y + 11.0, w, h, h / 2.0),
                CUTOUT,
            )]
        }
        Cutout::Notch => {
            let w = (d.width * 0.42).clamp(150.0, 210.0);
            let h = 32.0;
            vec![Shape::Rect(
                RRect(cx - w / 2.0, l.screen_y - 20.0, w, h + 20.0, 20.0),
                CUTOUT,
            )]
        }
    }
}

fn hex(c: Rgba) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

/// The drawing as SVG. The screen is a rect with id "screen" (fill black),
/// for a viewer to place a live image over; `screen_href` embeds one instead.
pub fn svg(d: &DeviceSpec, screen_href: Option<&str>) -> String {
    let l = layout(d);
    let mut s = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" viewBox=\"0 0 {w} {h}\" width=\"{w}\" height=\"{h}\" data-screen=\"{x} {y} {sw} {sh}\">\n",
        w = l.width,
        h = l.height,
        x = l.screen_x,
        y = l.screen_y,
        sw = d.width,
        sh = d.height
    );
    s.push_str(&format!(
        "<title>{} (original Sable drawing)</title>\n",
        xml_escape(&d.name)
    ));
    let shape_svg = |sh: &Shape| match sh {
        Shape::Rect(RRect(x, y, w, h, r), c) => format!(
            "<rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" rx=\"{r}\" fill=\"{}\"/>\n",
            hex(*c)
        ),
        Shape::Ring {
            cx,
            cy,
            r,
            width,
            color,
        } => {
            format!(
                "<circle cx=\"{cx}\" cy=\"{cy}\" r=\"{r}\" fill=\"none\" stroke=\"{}\" stroke-width=\"{width}\"/>\n",
                hex(*color)
            )
        }
    };
    for sh in body_shapes(d, &l) {
        s.push_str(&shape_svg(&sh));
    }
    s.push_str(&format!(
        "<clipPath id=\"screen-clip\"><rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"{}\"/></clipPath>\n",
        l.screen_x, l.screen_y, d.width, d.height, l.screen_radius
    ));
    s.push_str(&format!(
        "<rect id=\"screen\" x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"{}\" fill=\"#000\"/>\n",
        l.screen_x, l.screen_y, d.width, d.height, l.screen_radius
    ));
    if let Some(href) = screen_href {
        s.push_str(&format!(
            "<image clip-path=\"url(#screen-clip)\" x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" href=\"{}\" preserveAspectRatio=\"none\"/>\n",
            l.screen_x,
            l.screen_y,
            d.width,
            d.height,
            xml_escape(href)
        ));
    }
    for sh in cutout_shapes(d, &l) {
        s.push_str(&shape_svg(&sh));
    }
    s.push_str("</svg>\n");
    s
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

// ------------------------------------------------------------------ raster

/// A BGRA8 premultiplied canvas.
pub struct Canvas {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
    /// Pixels per point.
    pub k: f64,
}

fn rrect_sdf(px: f64, py: f64, r: &RRect) -> f64 {
    let RRect(x, y, w, h, rad) = *r;
    let rad = rad.min(w / 2.0).min(h / 2.0).max(0.0);
    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
    let qx = (px - cx).abs() - (w / 2.0 - rad);
    let qy = (py - cy).abs() - (h / 2.0 - rad);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - rad
}

impl Canvas {
    pub fn new(w_pt: f64, h_pt: f64, k: f64) -> Canvas {
        let (w, h) = ((w_pt * k).round() as usize, (h_pt * k).round() as usize);
        Canvas {
            w,
            h,
            px: vec![0; w * h * 4],
            k,
        }
    }

    fn blend(&mut self, i: usize, c: Rgba, cov: f64) {
        let a = c[3] as f64 / 255.0 * cov;
        if a <= 0.0 {
            return;
        }
        let p = &mut self.px[i * 4..i * 4 + 4];
        // BGRA premultiplied "over"
        for (j, ch) in [c[2], c[1], c[0]].iter().enumerate() {
            p[j] = (*ch as f64 * a + p[j] as f64 * (1.0 - a)).round() as u8;
        }
        p[3] = (255.0 * a + p[3] as f64 * (1.0 - a)).round() as u8;
    }

    /// Fill a region given by a signed distance (points) over a bounding box.
    fn fill(&mut self, bbox: (f64, f64, f64, f64), sdf: &dyn Fn(f64, f64) -> f64, c: Rgba) {
        let k = self.k;
        let (x0, y0) = (
            ((bbox.0 - 1.0) * k).floor().max(0.0) as usize,
            ((bbox.1 - 1.0) * k).floor().max(0.0) as usize,
        );
        let x1 = (((bbox.0 + bbox.2 + 1.0) * k).ceil() as usize).min(self.w);
        let y1 = (((bbox.1 + bbox.3 + 1.0) * k).ceil() as usize).min(self.h);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = sdf((x as f64 + 0.5) / k, (y as f64 + 0.5) / k);
                let cov = (0.5 - d * k).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend(y * self.w + x, c, cov);
                }
            }
        }
    }

    pub fn draw(&mut self, s: &Shape) {
        match s {
            Shape::Rect(r, c) => {
                let r = *r;
                self.fill((r.0, r.1, r.2, r.3), &|x, y| rrect_sdf(x, y, &r), *c);
            }
            Shape::Ring {
                cx,
                cy,
                r,
                width,
                color,
            } => {
                let (cx, cy, r, hw) = (*cx, *cy, *r, *width / 2.0);
                self.fill(
                    (cx - r - hw, cy - r - hw, 2.0 * (r + hw), 2.0 * (r + hw)),
                    &|x, y| (((x - cx).powi(2) + (y - cy).powi(2)).sqrt() - r).abs() - hw,
                    *color,
                );
            }
        }
    }

    pub fn circle(&mut self, cx: f64, cy: f64, r: f64, c: Rgba) {
        self.fill(
            (cx - r, cy - r, 2.0 * r, 2.0 * r),
            &|x, y| ((x - cx).powi(2) + (y - cy).powi(2)).sqrt() - r,
            c,
        );
    }

    /// Draw a BGRA image (any resolution) into a rounded rect, resampled.
    pub fn image(&mut self, src: &[u8], sw: usize, sh: usize, dst: RRect) {
        let k = self.k;
        let (x0, y0) = (
            (dst.0 * k).floor().max(0.0) as usize,
            (dst.1 * k).floor().max(0.0) as usize,
        );
        let x1 = (((dst.0 + dst.2) * k).ceil() as usize).min(self.w);
        let y1 = (((dst.1 + dst.3) * k).ceil() as usize).min(self.h);
        let (fx, fy) = (sw as f64 / (dst.2 * k), sh as f64 / (dst.3 * k));
        for y in y0..y1 {
            for x in x0..x1 {
                let (px, py) = ((x as f64 + 0.5) / k, (y as f64 + 0.5) / k);
                let cov = (0.5 - rrect_sdf(px, py, &dst) * k).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                // box-average the source pixels this pixel covers
                let sx0 = (((x as f64 - dst.0 * k) * fx).floor().max(0.0) as usize).min(sw - 1);
                let sy0 = (((y as f64 - dst.1 * k) * fy).floor().max(0.0) as usize).min(sh - 1);
                let sx1 = ((((x + 1) as f64 - dst.0 * k) * fx).ceil() as usize).clamp(sx0 + 1, sw);
                let sy1 = ((((y + 1) as f64 - dst.1 * k) * fy).ceil() as usize).clamp(sy0 + 1, sh);
                let mut acc = [0u32; 4];
                for sy in sy0..sy1 {
                    for sx in sx0..sx1 {
                        let p = &src[(sy * sw + sx) * 4..(sy * sw + sx) * 4 + 4];
                        for c in 0..4 {
                            acc[c] += p[c] as u32;
                        }
                    }
                }
                let n = ((sx1 - sx0) * (sy1 - sy0)) as u32;
                let (b, g, r, a) = (acc[0] / n, acc[1] / n, acc[2] / n, acc[3] / n);
                // the screen is opaque: treat the source as straight color over black
                let i = y * self.w + x;
                let p = &mut self.px[i * 4..i * 4 + 4];
                let _ = a; // the screen is opaque: draw its color at full coverage
                let a = cov;
                let blend = |s: u32, d: u8| (s as f64 * a + d as f64 * (1.0 - a)).round() as u8;
                p[0] = blend(b, p[0]);
                p[1] = blend(g, p[1]);
                p[2] = blend(r, p[2]);
                p[3] = (255.0 * a + p[3] as f64 * (1.0 - a)).round() as u8;
            }
        }
    }
}

/// A touch to draw: position in screen points and opacity (0..1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Touch {
    pub x: f64,
    pub y: f64,
    pub alpha: f64,
}

/// Draw touch circles (Simulator "Show Touches" style) at screen offset (ox, oy).
pub fn draw_touches(c: &mut Canvas, touches: &[Touch], ox: f64, oy: f64) {
    for t in touches {
        let a = t.alpha.clamp(0.0, 1.0);
        c.fill(
            (ox + t.x - 21.0, oy + t.y - 21.0, 42.0, 42.0),
            &|x, y| ((x - ox - t.x).powi(2) + (y - oy - t.y).powi(2)).sqrt() - 19.0,
            [255, 255, 255, (110.0 * a) as u8],
        );
        c.draw(&Shape::Ring {
            cx: ox + t.x,
            cy: oy + t.y,
            r: 19.0,
            width: 1.6,
            color: [60, 60, 66, (190.0 * a) as u8],
        });
    }
}

/// A screenshot inside the device drawing, with optional touches, at `k`
/// pixels per point. Returns BGRA, width, height and the layout.
pub fn compose(
    d: &DeviceSpec,
    screen: &[u8],
    sw: usize,
    sh: usize,
    touches: &[Touch],
    k: f64,
) -> (Vec<u8>, usize, usize, Layout) {
    let l = layout(d);
    let mut c = Canvas::new(l.width, l.height, k);
    for s in body_shapes(d, &l) {
        c.draw(&s);
    }
    c.image(
        screen,
        sw,
        sh,
        RRect(l.screen_x, l.screen_y, d.width, d.height, l.screen_radius),
    );
    for s in cutout_shapes(d, &l) {
        c.draw(&s);
    }
    draw_touches(&mut c, touches, l.screen_x, l.screen_y);
    (c.px, c.w, c.h, l)
}

/// A BGRA image turned a quarter, clockwise or not: returns it with its new
/// width and height (swapped).
pub fn rotate_bgra(px: &[u8], w: usize, h: usize, clockwise: bool) -> (Vec<u8>, usize, usize) {
    let mut out = vec![0u8; px.len()];
    let (nw, nh) = (h, w);
    for y in 0..h {
        for x in 0..w {
            let (nx, ny) = if clockwise {
                (h - 1 - y, x)
            } else {
                (y, w - 1 - x)
            };
            let (s, d) = (4 * (y * w + x), 4 * (ny * nw + nx));
            out[d..d + 4].copy_from_slice(&px[s..s + 4]);
        }
    }
    (out, nw, nh)
}

/// Touch circles over a bare screenshot (no frame), at `k` pixels per point.
pub fn overlay_touches(bgra: &mut Vec<u8>, w: usize, h: usize, k: f64, touches: &[Touch]) {
    if touches.is_empty() {
        return;
    }
    let mut c = Canvas {
        w,
        h,
        px: std::mem::take(bgra),
        k,
    };
    draw_touches(&mut c, touches, 0.0, 0.0);
    *bgra = c.px;
}

/// A pixel rectangle `[x0, x1) x [y0, y1)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PxRect {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
}

impl PxRect {
    pub fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }
    pub fn union(self, o: PxRect) -> PxRect {
        if self.is_empty() {
            return o;
        }
        if o.is_empty() {
            return self;
        }
        PxRect {
            x0: self.x0.min(o.x0),
            y0: self.y0.min(o.y0),
            x1: self.x1.max(o.x1),
            y1: self.y1.max(o.y1),
        }
    }
}

/// Where one BGRA image differs from another of the same size (`stride` bytes
/// per row): the bounding rectangle of the changed pixels, or None.
pub fn diff_rect(a: &[u8], b: &[u8], w: usize, h: usize) -> Option<PxRect> {
    let row = w * 4;
    let mut r: Option<PxRect> = None;
    for y in 0..h {
        let (ra, rb) = (&a[y * row..(y + 1) * row], &b[y * row..(y + 1) * row]);
        if ra == rb {
            continue;
        }
        let first = ra.iter().zip(rb).position(|(p, q)| p != q).unwrap_or(0) / 4;
        let last = row
            - 1
            - ra.iter()
                .rev()
                .zip(rb.iter().rev())
                .position(|(p, q)| p != q)
                .unwrap_or(0);
        let last = last / 4 + 1;
        r = Some(match r {
            None => PxRect {
                x0: first,
                y0: y,
                x1: last,
                y1: y + 1,
            },
            Some(r) => PxRect {
                x0: r.x0.min(first),
                y0: r.y0,
                x1: r.x1.max(last),
                y1: y + 1,
            },
        });
    }
    r
}

/// Live rendering of one phone for streams: the device art is drawn once,
/// and each new screen image redraws only the region that changed. With a
/// background colour the image is opaque (ready for JPEG); without one,
/// the area around the device is transparent.
pub struct Renderer {
    pub w: usize,
    pub h: usize,
    pub k: f64,
    /// The screen's rectangle in the image, in points (x, y, width, height).
    pub screen: (f64, f64, f64, f64),
    base: Vec<u8>,
    out: Vec<u8>,
    // the screen's pixel bounding box and per-pixel coverage (rounded corners)
    sb: PxRect,
    cov: Vec<u8>,
    // cutout art (island, notch) drawn over the screen: premultiplied BGRA in `ob`
    ob: PxRect,
    over: Vec<u8>,
    // source sample ranges per output column and row, for the current source size
    src: (usize, usize),
    xs: Vec<(u32, u32)>,
    ys: Vec<(u32, u32)>,
    // hashes of the last screen in 32-pixel chunks of each row: what changed,
    // without keeping a copy of the screen (0.4 MB instead of 12.6 MB at 3x)
    prev: Vec<u64>,
}

const CHUNK: usize = 32;

fn chunk_hash(px: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let (words, rest) = px.as_chunks::<8>();
    for w in words {
        h = (h ^ u64::from_le_bytes(*w))
            .wrapping_mul(0x0000_0100_0000_01b3)
            .rotate_left(29);
    }
    for b in rest {
        h = (h ^ *b as u64).wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

impl Renderer {
    pub fn new(d: &DeviceSpec, framed: bool, k: f64, bg: Option<[u8; 3]>) -> Renderer {
        let (wpt, hpt, sx, sy, radius, body, cutouts) = if framed {
            let l = layout(d);
            (
                l.width,
                l.height,
                l.screen_x,
                l.screen_y,
                l.screen_radius,
                body_shapes(d, &l),
                cutout_shapes(d, &l),
            )
        } else {
            (d.width, d.height, 0.0, 0.0, 0.0, Vec::new(), Vec::new())
        };
        let mut c = Canvas::new(wpt, hpt, k);
        if let Some([r, g, b]) = bg {
            for p in c.px.as_chunks_mut::<4>().0 {
                *p = [b, g, r, 255];
            }
        }
        for s in &body {
            c.draw(s);
        }
        let dst = RRect(sx, sy, d.width, d.height, radius);
        let sb = PxRect {
            x0: (sx * k).floor().max(0.0) as usize,
            y0: (sy * k).floor().max(0.0) as usize,
            x1: (((sx + d.width) * k).ceil() as usize).min(c.w),
            y1: (((sy + d.height) * k).ceil() as usize).min(c.h),
        };
        let mut cov = Vec::with_capacity((sb.x1 - sb.x0) * (sb.y1 - sb.y0));
        for y in sb.y0..sb.y1 {
            for x in sb.x0..sb.x1 {
                let (px, py) = ((x as f64 + 0.5) / k, (y as f64 + 0.5) / k);
                cov.push(
                    ((0.5 - rrect_sdf(px, py, &dst) * k).clamp(0.0, 1.0) * 255.0).round() as u8,
                );
            }
        }
        let mut layer = Canvas {
            w: c.w,
            h: c.h,
            px: vec![0; c.w * c.h * 4],
            k,
        };
        for s in &cutouts {
            layer.draw(s);
        }
        let mut ob = PxRect {
            x0: 0,
            y0: 0,
            x1: 0,
            y1: 0,
        };
        for y in 0..c.h {
            for x in 0..c.w {
                if layer.px[(y * c.w + x) * 4 + 3] != 0 {
                    ob = ob.union(PxRect {
                        x0: x,
                        y0: y,
                        x1: x + 1,
                        y1: y + 1,
                    });
                }
            }
        }
        let mut over = Vec::new();
        for y in ob.y0..ob.y1 {
            over.extend_from_slice(&layer.px[(y * c.w + ob.x0) * 4..(y * c.w + ob.x1) * 4]);
        }
        Renderer {
            w: c.w,
            h: c.h,
            k,
            screen: (sx, sy, d.width, d.height),
            out: c.px.clone(),
            base: c.px,
            sb,
            cov,
            ob,
            over,
            src: (0, 0),
            xs: Vec::new(),
            ys: Vec::new(),
            prev: Vec::new(),
        }
    }

    /// The current image (BGRA, premultiplied), `w` x `h`.
    pub fn image(&self) -> &[u8] {
        &self.out
    }

    /// Show a new screen image (`sw` x `sh` BGRA). Returns the part of the
    /// output image that changed, or None when the screen is the same.
    pub fn update(&mut self, src: &[u8], sw: usize, sh: usize) -> Option<PxRect> {
        if sw == 0 || sh == 0 || src.len() < sw * sh * 4 {
            return None;
        }
        let chunks = sw.div_ceil(CHUNK);
        let fresh = self.src != (sw, sh);
        if fresh {
            self.tables(sw, sh);
            self.prev = vec![0; chunks * sh];
        }
        let row = sw * 4;
        let mut dirty: Option<PxRect> = None;
        for y in 0..sh {
            for c in 0..chunks {
                let (x0, x1) = (c * CHUNK, ((c + 1) * CHUNK).min(sw));
                let h = chunk_hash(&src[y * row + x0 * 4..y * row + x1 * 4]);
                let slot = &mut self.prev[y * chunks + c];
                if *slot != h || fresh {
                    *slot = h;
                    let r = PxRect {
                        x0,
                        y0: y,
                        x1,
                        y1: y + 1,
                    };
                    dirty = Some(dirty.map_or(r, |d| d.union(r)));
                }
            }
        }
        let dirty_src = dirty?;
        // output columns/rows whose samples overlap the changed source pixels
        let overlap = |t: &[(u32, u32)], lo: usize, hi: usize| -> Option<(usize, usize)> {
            let a = t
                .iter()
                .position(|&(s0, s1)| (s1 as usize) > lo && (s0 as usize) < hi)?;
            let b = t
                .iter()
                .rposition(|&(s0, s1)| (s1 as usize) > lo && (s0 as usize) < hi)?;
            Some((a, b + 1))
        };
        let (cx0, cx1) = overlap(&self.xs, dirty_src.x0, dirty_src.x1)?;
        let (cy0, cy1) = overlap(&self.ys, dirty_src.y0, dirty_src.y1)?;
        let r = PxRect {
            x0: self.sb.x0 + cx0,
            y0: self.sb.y0 + cy0,
            x1: self.sb.x0 + cx1,
            y1: self.sb.y0 + cy1,
        };
        self.draw_screen(src, sw, r);
        Some(r)
    }

    fn tables(&mut self, sw: usize, sh: usize) {
        let (sx, sy, dw, dh) = self.screen;
        let k = self.k;
        let (fx, fy) = (sw as f64 / (dw * k), sh as f64 / (dh * k));
        let axis = |lo: usize, hi: usize, origin: f64, f: f64, n: usize| -> Vec<(u32, u32)> {
            (lo..hi)
                .map(|x| {
                    let s0 = (((x as f64 - origin * k) * f).floor().max(0.0) as usize).min(n - 1);
                    let s1 = ((((x + 1) as f64 - origin * k) * f).ceil() as usize).clamp(s0 + 1, n);
                    (s0 as u32, s1 as u32)
                })
                .collect()
        };
        self.xs = axis(self.sb.x0, self.sb.x1, sx, fx, sw);
        self.ys = axis(self.sb.y0, self.sb.y1, sy, fy, sh);
        self.src = (sw, sh);
    }

    fn draw_screen(&mut self, src: &[u8], sw: usize, r: PxRect) {
        let bw = self.sb.x1 - self.sb.x0;
        for y in r.y0..r.y1 {
            let (s0y, s1y) = self.ys[y - self.sb.y0];
            for x in r.x0..r.x1 {
                let c = self.cov[(y - self.sb.y0) * bw + (x - self.sb.x0)] as u32;
                let i = (y * self.w + x) * 4;
                if c == 0 {
                    continue;
                }
                let (s0x, s1x) = self.xs[x - self.sb.x0];
                let mut acc = [0u32; 3];
                for sy in s0y..s1y {
                    let rowp = &src[(sy as usize * sw + s0x as usize) * 4
                        ..(sy as usize * sw + s1x as usize) * 4];
                    for p in rowp.as_chunks::<4>().0 {
                        acc[0] += p[0] as u32;
                        acc[1] += p[1] as u32;
                        acc[2] += p[2] as u32;
                    }
                }
                let n = (s1x - s0x) * (s1y - s0y);
                let base = &self.base[i..i + 4];
                let px = &mut self.out[i..i + 4];
                for ch in 0..3 {
                    px[ch] = ((acc[ch] / n * c + base[ch] as u32 * (255 - c) + 127) / 255) as u8;
                }
                px[3] = ((255 * c + base[3] as u32 * (255 - c) + 127) / 255) as u8;
                // cutout art over the screen
                if x >= self.ob.x0 && x < self.ob.x1 && y >= self.ob.y0 && y < self.ob.y1 {
                    let j = ((y - self.ob.y0) * (self.ob.x1 - self.ob.x0) + (x - self.ob.x0)) * 4;
                    let o = &self.over[j..j + 4];
                    let ia = 255 - o[3] as u32;
                    for ch in 0..4 {
                        px[ch] = (o[ch] as u32 + (px[ch] as u32 * ia + 127) / 255).min(255) as u8;
                    }
                }
            }
        }
    }

    /// The current image with touch circles drawn on a copy.
    pub fn with_touches(&self, touches: &[Touch]) -> Vec<u8> {
        let mut c = Canvas {
            w: self.w,
            h: self.h,
            px: self.out.clone(),
            k: self.k,
        };
        draw_touches(&mut c, touches, self.screen.0, self.screen.1);
        c.px
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn caps(island: bool, home: u32, radius: f64) -> Json {
        Json::parse(&format!(
            r#"{{"capabilities":{{"HomeButtonType":{home},"DeviceSupportsDynamicIsland":{island},"ScreenDimensionsCapability":{{"main-screen-width":1206,"main-screen-height":2622,"main-screen-scale":3}},"displays":[{{"cornerRadiusUL":{radius}}}],"ArtworkTraits":{{"ArtworkDeviceIdiom":"phone"}}}}}}"#
        ))
        .unwrap()
    }
    #[test]
    fn specs_and_layout() {
        let d = DeviceSpec::from_capabilities("iPhone 18 Pro", &caps(true, 2, 62.0)).unwrap();
        assert_eq!((d.width, d.height, d.scale), (402.0, 874.0, 3.0));
        assert_eq!(d.cutout, Cutout::DynamicIsland);
        assert!(d.camera_control && !d.home_button);
        let n = DeviceSpec::from_capabilities("iPhone 11", &caps(false, 2, 41.5)).unwrap();
        assert_eq!(n.cutout, Cutout::Notch);
        assert!(!n.camera_control);
        let se = DeviceSpec::from_capabilities("iPhone SE (3rd generation)", &caps(false, 1, 0.0))
            .unwrap();
        assert!(se.home_button && se.cutout == Cutout::None);
        assert!(
            !DeviceSpec::from_capabilities("iPhone 16e", &caps(false, 2, 47.3))
                .unwrap()
                .camera_control
        );
        let l = layout(&d);
        assert!(l.screen_x > 0.0 && l.screen_x + d.width < l.width);
        let svg = svg(&d, None);
        assert!(svg.contains("id=\"screen\"") && svg.contains("<title>iPhone 18 Pro"));
    }
    #[test]
    fn rotate_bgra_quarter_turns() {
        // 3x2: pixel value = index
        let px: Vec<u8> = (0..6u8).flat_map(|i| [i, i, i, 255]).collect();
        let (cw, w, h) = rotate_bgra(&px, 3, 2, true);
        assert_eq!((w, h), (2, 3));
        let at = |v: &[u8], x: usize, y: usize, w: usize| v[4 * (y * w + x)];
        // clockwise: the left column becomes the top row, read bottom to top
        assert_eq!([at(&cw, 0, 0, 2), at(&cw, 1, 0, 2)], [3, 0]);
        let (back, w2, h2) = rotate_bgra(&cw, w, h, false);
        assert_eq!((w2, h2), (3, 2));
        assert_eq!(back, px);
    }
    #[test]
    fn compose_keeps_the_screen_and_draws_the_frame() {
        let d = DeviceSpec::generic("test", 40.0, 80.0, 8.0);
        let screen = [0u8, 0, 255, 255].repeat(40 * 80);
        let (px, w, h, l) = compose(
            &d,
            &screen,
            40,
            80,
            &[Touch {
                x: 20.0,
                y: 40.0,
                alpha: 1.0,
            }],
            1.0,
        );
        assert_eq!((w, h), (l.width as usize, l.height as usize));
        let at = |x: f64, y: f64| {
            let i = ((y as usize) * w + x as usize) * 4;
            [px[i], px[i + 1], px[i + 2], px[i + 3]]
        };
        assert_eq!(
            at(l.screen_x + 5.0, l.screen_y + 70.0),
            [0, 0, 255, 255],
            "screen pixel is red"
        );
        assert_eq!(at(1.0, 1.0)[3], 0, "outside the body is transparent");
        let bezel = at(l.screen_x - 4.0, l.screen_y + 40.0);
        assert!(
            bezel[0] < 20 && bezel[3] == 255,
            "bezel is near black: {bezel:?}"
        );
        let touch = at(l.screen_x + 20.0, l.screen_y + 40.0);
        assert!(touch[0] > 30, "touch circle lightens the screen: {touch:?}");
    }
    #[test]
    fn renderer_matches_compose_and_updates_incrementally() {
        let d = DeviceSpec::from_capabilities("iPhone 18 Pro", &caps(true, 2, 62.0)).unwrap();
        let (sw, sh) = (1206usize, 2622usize);
        let mut src: Vec<u8> = (0..sw * sh)
            .flat_map(|i| {
                [
                    (i % 251) as u8,
                    (i / 7 % 241) as u8,
                    (i / 13 % 239) as u8,
                    255,
                ]
            })
            .collect();
        for k in [0.5, 1.0] {
            let (want, w, h, _) = compose(&d, &src, sw, sh, &[], k);
            let mut r = Renderer::new(&d, true, k, None);
            assert_eq!((r.w, r.h), (w, h));
            let first = r.update(&src, sw, sh).unwrap();
            assert!(first.x1 > first.x0 && first.y1 > first.y0);
            let off = r
                .image()
                .iter()
                .zip(&want)
                .filter(|(a, b)| (**a as i32 - **b as i32).abs() > 2)
                .count();
            assert!(
                off < w * h / 500,
                "k={k}: {off} channels differ from compose"
            );
            assert_eq!(
                r.update(&src, sw, sh),
                None,
                "same screen: nothing to redraw"
            );
            // change a 30x30 pixel patch: only its region is redrawn, and the
            // result equals a fresh render of the new screen
            for y in 900..930 {
                for x in 600..630 {
                    src[(y * sw + x) * 4] ^= 0x80;
                }
            }
            let dirty = r.update(&src, sw, sh).unwrap();
            assert!(
                // x: changes are found per 32-pixel chunk (here 576..640 = 21.3 pt)
                (dirty.x1 - dirty.x0) as f64 <= 22.0 * k + 2.0
                    && (dirty.y1 - dirty.y0) as f64 <= 12.0 * k + 2.0,
                "{dirty:?}"
            );
            let mut fresh = Renderer::new(&d, true, k, None);
            fresh.update(&src, sw, sh);
            assert!(r.image() == fresh.image(), "incremental equals fresh");
        }
        // opaque on a background, and unframed at the screen's size
        let r = Renderer::new(&d, false, 1.0, Some([1, 2, 3]));
        assert_eq!((r.w, r.h), (402, 874));
        assert!(r.image().chunks(4).all(|p| p == [3, 2, 1, 255]));
    }
}
