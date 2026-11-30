//! What `sable build PATH` is pointed at: a .xcworkspace, a .xcodeproj or a
//! SwiftPM package (Package.swift), found the way Xcode and `xcodebuild` do.
use crate::fsutil;
use sabled::error::ApiError;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    Workspace(PathBuf),
    Project(PathBuf),
    Package(PathBuf),
}

impl Input {
    pub fn path(&self) -> &Path {
        match self {
            Input::Workspace(p) | Input::Project(p) | Input::Package(p) => p,
        }
    }
    pub fn kind(&self) -> &'static str {
        match self {
            Input::Workspace(_) => "xcworkspace",
            Input::Project(_) => "xcodeproj",
            Input::Package(_) => "swiftpm",
        }
    }
}

/// A workspace that only wraps its own project (`Foo.xcodeproj/project.xcworkspace`)
/// or holds nothing but itself is not what the user means.
fn real_workspace(p: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(p.join("contents.xcworkspacedata")) else {
        return false;
    };
    !text.contains("location = \"self:\"") && text.contains("FileRef")
}

pub fn detect(path: &Path) -> Result<Input, ApiError> {
    let path = fsutil::absolute(path);
    if !path.exists() {
        return Err(ApiError::not_found(format!(
            "{} does not exist",
            path.display()
        )));
    }
    match fsutil::ext(&path).as_str() {
        "xcworkspace" => return Ok(Input::Workspace(path)),
        "xcodeproj" => return Ok(Input::Project(path)),
        "swiftpm" if path.join("Package.swift").is_file() => return Ok(Input::Package(path)),
        _ => {}
    }
    if path.is_file() {
        if fsutil::file_name(&path) == "Package.swift" {
            return Ok(Input::Package(path.parent().unwrap().to_path_buf()));
        }
        return Err(ApiError::invalid(format!(
            "{} is not a project: give a directory, an .xcworkspace, an .xcodeproj or a Package.swift",
            path.display()
        )));
    }
    let mut workspaces = Vec::new();
    let mut projects = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&path) {
        for e in entries.flatten() {
            let p = e.path();
            match fsutil::ext(&p).as_str() {
                "xcworkspace" if real_workspace(&p) => workspaces.push(p),
                "xcodeproj" => projects.push(p),
                _ => {}
            }
        }
    }
    workspaces.sort();
    projects.sort();
    let names = |v: &[PathBuf]| {
        v.iter()
            .map(|p| fsutil::file_name(p))
            .collect::<Vec<_>>()
            .join(", ")
    };
    if workspaces.len() == 1 {
        return Ok(Input::Workspace(workspaces.remove(0)));
    }
    if workspaces.len() > 1 {
        return Err(ApiError::invalid(format!(
            "{} has several workspaces ({}); pass one, e.g. `sable build {}`",
            path.display(),
            names(&workspaces),
            workspaces[0].display()
        )));
    }
    if projects.len() == 1 {
        return Ok(Input::Project(projects.remove(0)));
    }
    if projects.len() > 1 {
        return Err(ApiError::invalid(format!(
            "{} has several projects ({}); pass one, e.g. `sable build {}`",
            path.display(),
            names(&projects),
            projects[0].display()
        )));
    }
    if path.join("Package.swift").is_file() {
        return Ok(Input::Package(path));
    }
    // A plain folder of Swift sources (an @main App, optional Info.plist and assets).
    if crate::fsutil::walk_files(&path)
        .iter()
        .any(|f| crate::fsutil::ext(f) == "swift")
    {
        return Ok(Input::Package(path));
    }
    Err(ApiError::not_found(format!(
        "no .xcworkspace, .xcodeproj, Package.swift or Swift sources in {}",
        path.display()
    )))
}
