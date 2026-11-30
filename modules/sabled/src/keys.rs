//! US keyboard layout: characters and key names to HID keyboard usages
//! (usage page 7) and whether Shift is held.

pub const NAMES: &[&str] = &[
    "return",
    "enter",
    "delete",
    "backspace",
    "escape",
    "tab",
    "space",
    "up",
    "down",
    "left",
    "right",
    "forward_delete",
];

pub fn usage_for_name(name: &str) -> Option<(u32, bool)> {
    let u = match name.to_ascii_lowercase().as_str() {
        "return" | "enter" => 0x28,
        "delete" | "backspace" => 0x2A,
        "escape" | "esc" => 0x29,
        "tab" => 0x2B,
        "space" => 0x2C,
        "right" => 0x4F,
        "left" => 0x50,
        "down" => 0x51,
        "up" => 0x52,
        "forward_delete" => 0x4C,
        _ => {
            let mut chars = name.chars();
            let c = chars.next()?;
            return if chars.next().is_none() {
                usage_for_char(c)
            } else {
                None
            };
        }
    };
    Some((u, false))
}

pub fn usage_for_char(c: char) -> Option<(u32, bool)> {
    const UNSHIFTED: &str = r"-=[]\;'`,./";
    const UNSHIFTED_USAGE: [u32; 11] = [
        0x2D, 0x2E, 0x2F, 0x30, 0x31, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38,
    ];
    const SHIFTED: &str = "_+{}|:\"~<>?";
    const SHIFTED_DIGITS: &str = "!@#$%^&*()";
    Some(match c {
        'a'..='z' => (4 + (c as u32 - 'a' as u32), false),
        'A'..='Z' => (4 + (c as u32 - 'A' as u32), true),
        '1'..='9' => (0x1E + (c as u32 - '1' as u32), false),
        '0' => (0x27, false),
        ' ' => (0x2C, false),
        '\n' => (0x28, false),
        '\t' => (0x2B, false),
        _ => {
            if let Some(i) = UNSHIFTED.find(c) {
                (UNSHIFTED_USAGE[i], false)
            } else if let Some(i) = SHIFTED.find(c) {
                (UNSHIFTED_USAGE[i], true)
            } else {
                let i = SHIFTED_DIGITS.find(c)?;
                (if i == 9 { 0x27 } else { 0x1E + i as u32 }, true)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn us_layout() {
        assert_eq!(usage_for_char('h'), Some((0x0B, false)));
        assert_eq!(usage_for_char('H'), Some((0x0B, true)));
        assert_eq!(usage_for_char('!'), Some((0x1E, true)));
        assert_eq!(usage_for_char(')'), Some((0x27, true)));
        assert_eq!(usage_for_char('?'), Some((0x38, true)));
        assert_eq!(usage_for_char('\n'), Some((0x28, false)));
        assert_eq!(usage_for_char('é'), None);
        assert_eq!(usage_for_name("Return"), Some((0x28, false)));
        assert_eq!(usage_for_name("x"), Some((0x1B, false)));
        assert_eq!(usage_for_name("nope"), None);
    }
}
