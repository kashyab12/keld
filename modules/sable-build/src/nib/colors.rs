//! UIColor archiving as ibtool does it: system colours by name, asset
//! catalog colours by name (with fallback components), and custom colours
//! converted to sRGB (or gamma-2.2 gray) the way Interface Builder stores
//! them. Display P3 and the calibrated (gamma 1.8) spaces are converted
//! colorimetrically; values outside sRGB stay as extended-range components.
use super::Nib;
use super::archive::{Archive, Id};
use crate::xml::Element;
use std::collections::HashMap;

fn fmt3(v: f64) -> String {
    let s = format!("{:.3}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
    if s == "-0" { "0".into() } else { s }
}

/// Writes a component as UIKit's f32 plus the `-Double` twin when the f32
/// loses precision.
fn component(a: &mut Archive, id: Id, key: &str, v: f64) {
    a.f32(id, key, v);
    if (v as f32) as f64 != v {
        a.f64(id, &format!("{key}-Double"), v);
    }
}

fn rgb_body(a: &mut Archive, id: Id, r: f64, g: f64, b: f64, alpha: f64) {
    a.int(id, "UIColorComponentCount", 4);
    component(a, id, "UIRed", r);
    component(a, id, "UIGreen", g);
    component(a, id, "UIBlue", b);
    component(a, id, "UIAlpha", alpha);
    let mut s = format!("{} {} {}", fmt3(r), fmt3(g), fmt3(b));
    if alpha != 1.0 {
        s.push_str(&format!(" {}", fmt3(alpha)));
    }
    a.set(id, "NSRGB", super::archive::Val::Data(s.into_bytes()));
    a.int(id, "NSColorSpace", 2);
}

fn white_body(a: &mut Archive, id: Id, w: f64, alpha: f64) {
    a.int(id, "UIColorComponentCount", 2);
    component(a, id, "UIWhite", w);
    component(a, id, "UIAlpha", alpha);
    let mut s = fmt3(w);
    if alpha != 1.0 {
        s.push_str(&format!(" {}", fmt3(alpha)));
    }
    a.set(id, "NSWhite", super::archive::Val::Data(s.into_bytes()));
    a.int(id, "NSColorSpace", 4);
}

pub fn system_white(a: &mut Archive, name: &str, w: f64, alpha: f64) -> Id {
    let id = a.add("UIColor");
    a.str_key(id, "UISystemColorName", name);
    white_body(a, id, w, alpha);
    id
}

/// A system colour by name; `fallback` supplies its components (from the
/// document's resources) when known.
pub fn system(nib: &mut Nib, name: &str, fallback: Option<&Element>) -> Id {
    let a = &mut nib.a;
    let id = a.add("UIColor");
    a.str_key(id, "UISystemColorName", name);
    match fallback.map(components) {
        Some(Comp::Rgb(r, g, b, al)) => rgb_body(a, id, r, g, b, al),
        Some(Comp::White(w, al)) => white_body(a, id, w, al),
        None => match name {
            "labelColor" | "blackColor" => white_body(a, id, 0.0, 1.0),
            "clearColor" => white_body(a, id, 0.0, 0.0),
            _ => white_body(a, id, 1.0, 1.0),
        },
    }
    id
}

enum Comp {
    Rgb(f64, f64, f64, f64),
    White(f64, f64),
}

fn srgb_to_linear(v: f64) -> f64 {
    let s = v.signum();
    let v = v.abs();
    s * if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}
fn linear_to_srgb(v: f64) -> f64 {
    let s = v.signum();
    let v = v.abs();
    s * if v <= 0.0031308 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

fn mat(m: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

/// Display P3 (sRGB transfer, P3 primaries, D65) to extended sRGB.
fn p3_to_srgb(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    const P3_TO_SRGB: [[f64; 3]; 3] = [
        [1.2249401, -0.2249404, 0.0],
        [-0.0420569, 1.0420571, 0.0],
        [-0.0196376, -0.0786361, 1.0982735],
    ];
    let l = mat(
        &P3_TO_SRGB,
        [srgb_to_linear(r), srgb_to_linear(g), srgb_to_linear(b)],
    );
    (
        linear_to_srgb(l[0]),
        linear_to_srgb(l[1]),
        linear_to_srgb(l[2]),
    )
}

/// Generic RGB (gamma 1.8, Apple RGB primaries, D65 adapted) to sRGB.
fn generic_rgb_to_srgb(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    const APPLE_TO_SRGB: [[f64; 3]; 3] = [
        [1.0686, -0.0786, 0.0099],
        [0.0244, 0.9601, 0.0155],
        [0.0252, 0.0304, 0.9444],
    ];
    let lin = |v: f64| v.signum() * v.abs().powf(1.8);
    let l = mat(&APPLE_TO_SRGB, [lin(r), lin(g), lin(b)]);
    (
        linear_to_srgb(l[0]),
        linear_to_srgb(l[1]),
        linear_to_srgb(l[2]),
    )
}

fn components(c: &Element) -> Comp {
    let g = |k: &str| c.attr(k).and_then(|v| v.parse::<f64>().ok());
    let alpha = g("alpha").unwrap_or(1.0);
    let space = c
        .attr("customColorSpace")
        .or(c.attr("colorSpace"))
        .unwrap_or("sRGB");
    if let Some(w) = g("white") {
        let w = match space {
            "calibratedWhite" | "genericGrayColorSpace" => w.powf(1.8 / 2.2),
            "deviceWhite" => w,
            _ => w,
        };
        return Comp::White(w, alpha);
    }
    let (r, gg, b) = (
        g("red").unwrap_or(0.0),
        g("green").unwrap_or(0.0),
        g("blue").unwrap_or(0.0),
    );
    let (r, gg, b) = match space {
        "displayP3" => p3_to_srgb(r, gg, b),
        "calibratedRGB" => generic_rgb_to_srgb(r, gg, b),
        _ => (r, gg, b),
    };
    Comp::Rgb(r, gg, b, alpha)
}

pub fn encode(
    nib: &mut Nib,
    c: &Element,
    named: &HashMap<String, &Element>,
    system_colors: &HashMap<String, &Element>,
) -> Result<Id, String> {
    if let Some(name) = c.attr("systemColor") {
        return Ok(system(nib, name, system_colors.get(name).copied()));
    }
    if let Some(name) = c.attr("name") {
        let a = &mut nib.a;
        let id = a.add("UIColor");
        a.str_key(id, "UIDynamicCatalogName", name);
        a.boolean(id, "UIDynamicCatalogUseNibBundle", false);
        match named.get(name).map(|e| components(e)) {
            Some(Comp::Rgb(r, g, b, al)) => rgb_body(a, id, r, g, b, al),
            Some(Comp::White(w, al)) => white_body(a, id, w, al),
            None => white_body(a, id, 0.0, 1.0),
        }
        return Ok(id);
    }
    if c.attr("cocoaTouchSystemColor").is_some() {
        let name = c.attr("cocoaTouchSystemColor").unwrap();
        return Ok(system(nib, name, None));
    }
    let comp = components(c);
    let space = c
        .attr("customColorSpace")
        .or(c.attr("colorSpace"))
        .unwrap_or("");
    let a = &mut nib.a;
    if let Comp::White(w, al) = comp
        && space == "genericGamma22GrayColorSpace"
    {
        let name = match (w, al) {
            (w, al) if w == 1.0 && al == 1.0 => Some("whiteColor"),
            (w, al) if w == 0.0 && al == 0.0 => Some("clearColor"),
            (w, al) if w == 0.0 && al == 1.0 => Some("blackColor"),
            _ => None,
        };
        if let Some(n) = name {
            return Ok(system_white(a, n, w, al));
        }
    }
    let id = a.add("UIColor");
    match comp {
        Comp::Rgb(r, g, b, al) => rgb_body(a, id, r, g, b, al),
        Comp::White(w, al) => white_body(a, id, w, al),
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    #[test]
    fn conversions_match_interface_builder() {
        let (r, g, b) = super::p3_to_srgb(1.0, 0.0, 0.0);
        assert!(
            (r - 1.093).abs() < 0.002 && (g + 0.227).abs() < 0.003 && (b + 0.150).abs() < 0.003,
            "{r} {g} {b}"
        );
        assert!((0.33f64.powf(1.8 / 2.2) - 0.404).abs() < 0.001);
        let (r, g, b) = super::generic_rgb_to_srgb(0.1, 0.2, 0.3);
        assert!(
            (r - 0.128).abs() < 0.01 && (g - 0.263).abs() < 0.01 && (b - 0.373).abs() < 0.01,
            "{r} {g} {b}"
        );
        assert_eq!(super::fmt3(0.5333), "0.533");
        assert_eq!(super::fmt3(1.0), "1");
    }
}
