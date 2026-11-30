//! Storyboard and xib compiler (stub until the NIB writer lands).
use std::path::Path;

pub fn compile_storyboard(_src: &Path, _out: &Path, _module: &str) -> Result<(), String> {
    Err("storyboards are not compiled yet".into())
}

pub fn compile_xib(_src: &Path, _out: &Path, _module: &str) -> Result<(), String> {
    Err("xibs are not compiled yet".into())
}
