//! Render the device-frame art for device types: `frames OUT_DIR TYPE.simdevicetype...`
//! (a gradient stands in for the screen). Writes NAME.png and NAME.svg.
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = std::path::PathBuf::from(&args[0]);
    for dir in &args[1..] {
        let p = std::path::Path::new(dir);
        let name = p.file_stem().unwrap().to_string_lossy().into_owned();
        let caps = std::fs::read(p.join("Contents/Resources/capabilities.plist")).unwrap();
        let caps = sabled::plist::parse(&caps).unwrap();
        let d = sabled::frame::DeviceSpec::from_capabilities(&name, &caps).unwrap();
        let (sw, sh) = (d.width as usize, d.height as usize);
        let mut screen = vec![0u8; sw * sh * 4];
        for y in 0..sh {
            for x in 0..sw {
                let i = (y * sw + x) * 4;
                screen[i..i + 4].copy_from_slice(&[
                    (255 * y / sh) as u8,
                    120,
                    (255 * x / sw) as u8,
                    255,
                ]);
            }
        }
        let touches = [sabled::frame::Touch {
            x: d.width / 2.0,
            y: d.height / 2.0,
            alpha: 1.0,
        }];
        let (px, w, h, _) = sabled::frame::compose(&d, &screen, sw, sh, &touches, 2.0);
        std::fs::write(
            out.join(format!("{name}.png")),
            sabled::codec::png_from_bgra(&px, w, h),
        )
        .unwrap();
        std::fs::write(
            out.join(format!("{name}.svg")),
            sabled::frame::svg(&d, None),
        )
        .unwrap();
        println!("{name}: {}", d.json());
    }
}
