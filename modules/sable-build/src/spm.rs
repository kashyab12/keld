//! Swift packages: dependencies of Xcode projects, and SwiftPM app packages.
use crate::build::{Log, Product, Request};
use crate::detect::Input;
use crate::sdk::Sdk;
use crate::toolchain::Toolchain;
use crate::xcode::{PackageProduct, Project};
use sabled::error::ApiError;
use sabled::store::Paths;
use std::path::{Path, PathBuf};

pub struct Env<'a> {
    pub sdk: &'a Sdk,
    pub tc: &'a Toolchain,
    pub log: &'a Log,
    pub derived: &'a Path,
    pub config: &'a str,
    pub jobs: usize,
    pub module_cache: &'a Path,
    pub deployment_target: &'a str,
}

/// What one or more package products contribute to a target.
#[derive(Clone, Debug, Default)]
pub struct Contribution {
    pub swift_flags: Vec<String>,
    pub cc_flags: Vec<String>,
    pub objects: Vec<PathBuf>,
    pub link_flags: Vec<String>,
    pub resource_bundles: Vec<PathBuf>,
    pub embed: Vec<PathBuf>,
}

#[derive(Clone, Debug, Default)]
pub struct Outputs {
    pub warnings: Vec<String>,
}

impl Outputs {
    pub fn for_products(&self, _products: &[String]) -> Contribution {
        Contribution::default()
    }
}

pub fn build_for_xcode(
    _env: &Env,
    _projects: &[Project],
    _input: &Input,
    _wanted: &[(usize, PackageProduct)],
) -> Result<Outputs, ApiError> {
    Err(ApiError::not_supported("Swift package dependencies are not built yet"))
}

pub fn build_package_app(
    _paths: &Paths,
    _req: &Request,
    _log: &Log,
    _sdk: &Sdk,
    _tc: &Toolchain,
    _dir: &Path,
) -> Result<Product, ApiError> {
    Err(ApiError::not_supported("SwiftPM app packages are not built yet"))
}
