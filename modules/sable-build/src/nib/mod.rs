//! Storyboard and xib compiler: the open replacement for `ibtool --compile`
//! for iOS. It reads Interface Builder XML and writes the NIBArchive files
//! UIKit loads, laid out the way ibtool lays them out:
//!
//! - a .xib becomes one .nib (File's Owner and First Responder proxies, the
//!   top-level objects, outlets, actions, runtime attributes);
//! - a .storyboard becomes a .storyboardc directory: one nib per view
//!   controller that can be instantiated on its own (the initial one, those
//!   with a storyboard identifier, segue destinations), with controllers
//!   reached only by relationship segues (navigation root, tab children)
//!   embedded in their parent's nib; one nib per controller view
//!   (`<vc>-view-<view>`), loaded with the controller as File's Owner and
//!   cross-nib references passed through `UpstreamPlaceholder-N` proxies;
//!   segue templates; table/collection prototype cells as nested nibs; and an
//!   Info.plist mapping identifiers to nib names.
//!
//! What each element encodes to was derived from ibtool output (Xcode 27.2)
//! with an original NIBArchive reader, and is checked by loading the result
//! on Apple's Simulator. docs/build.md lists the supported elements and
//! attributes; anything else is reported as an error rather than dropped.
pub mod archive;
mod colors;

use crate::plistw::Plist;
use crate::xml::{self, Element};
use archive::{Archive, Id, Val};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

type R<T> = Result<T, String>;
/// Compiled nibs by name.
type Nibs = Vec<(String, Vec<u8>)>;

pub fn compile_xib(src: &Path, out: &Path, module: &str) -> R<()> {
    let doc = load(src)?;
    let c = Compiler::new(&doc, module, false);
    let bytes = c.xib()?;
    if let Some(d) = out.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(out, bytes).map_err(|e| format!("{}: {e}", out.display()))
}

pub fn compile_storyboard(src: &Path, out: &Path, module: &str) -> R<()> {
    let doc = load(src)?;
    let c = Compiler::new(&doc, module, true);
    let (files, info) = c.storyboard()?;
    let _ = std::fs::remove_dir_all(out);
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    for (name, bytes) in files {
        std::fs::write(out.join(format!("{name}.nib")), bytes).map_err(|e| e.to_string())?;
    }
    std::fs::write(out.join("Info.plist"), info.to_xml()).map_err(|e| e.to_string())
}

fn load(src: &Path) -> R<Element> {
    let text = std::fs::read_to_string(src).map_err(|e| e.to_string())?;
    let doc = xml::parse(&text)?;
    if doc.name != "document" {
        return Err("not an Interface Builder document".into());
    }
    match doc.attr("targetRuntime") {
        Some("iOS.CocoaTouch") | None => Ok(doc),
        Some(other) => Err(format!(
            "targetRuntime {other} is not supported (iOS documents only)"
        )),
    }
}

// ------------------------------------------------------------------ lookups

fn f(e: &Element, k: &str) -> Option<f64> {
    e.attr(k).and_then(|v| v.parse().ok())
}
fn yes(e: &Element, k: &str) -> bool {
    e.attr(k) == Some("YES")
}
fn no(e: &Element, k: &str) -> bool {
    e.attr(k) == Some("NO")
}

const CONTROLLERS: &[(&str, &str)] = &[
    ("viewController", "UIViewController"),
    ("tableViewController", "UITableViewController"),
    ("collectionViewController", "UICollectionViewController"),
    ("navigationController", "UINavigationController"),
    ("tabBarController", "UITabBarController"),
    ("pageViewController", "UIPageViewController"),
    ("splitViewController", "UISplitViewController"),
    ("avPlayerViewController", "AVPlayerViewController"),
    ("hostingController", "UIViewController"),
];

const VIEWS: &[(&str, &str)] = &[
    ("view", "UIView"),
    ("containerView", "UIView"),
    ("label", "UILabel"),
    ("button", "UIButton"),
    ("imageView", "UIImageView"),
    ("stackView", "UIStackView"),
    ("scrollView", "UIScrollView"),
    ("tableView", "UITableView"),
    ("tableViewCell", "UITableViewCell"),
    ("tableViewCellContentView", "UITableViewCellContentView"),
    ("collectionView", "UICollectionView"),
    ("collectionViewCell", "UICollectionViewCell"),
    ("collectionViewCellContentView", "UIView"),
    ("collectionReusableView", "UICollectionReusableView"),
    ("textField", "UITextField"),
    ("textView", "UITextView"),
    ("switch", "UISwitch"),
    ("slider", "UISlider"),
    ("stepper", "UIStepper"),
    ("segmentedControl", "UISegmentedControl"),
    ("activityIndicatorView", "UIActivityIndicatorView"),
    ("progressView", "UIProgressView"),
    ("pageControl", "UIPageControl"),
    ("navigationBar", "UINavigationBar"),
    ("toolbar", "UIToolbar"),
    ("tabBar", "UITabBar"),
    ("searchBar", "UISearchBar"),
    ("datePicker", "UIDatePicker"),
    ("pickerView", "UIPickerView"),
    ("visualEffectView", "UIVisualEffectView"),
    ("mapView", "MKMapView"),
    ("wkWebView", "WKWebView"),
    ("control", "UIControl"),
];

const GESTURES: &[(&str, &str)] = &[
    ("tapGestureRecognizer", "UITapGestureRecognizer"),
    ("longPressGestureRecognizer", "UILongPressGestureRecognizer"),
    ("panGestureRecognizer", "UIPanGestureRecognizer"),
    ("swipeGestureRecognizer", "UISwipeGestureRecognizer"),
    ("pinchGestureRecognizer", "UIPinchGestureRecognizer"),
    ("rotationGestureRecognizer", "UIRotationGestureRecognizer"),
    (
        "screenEdgePanGestureRecognizer",
        "UIScreenEdgePanGestureRecognizer",
    ),
];

fn lookup(table: &[(&str, &'static str)], name: &str) -> Option<&'static str> {
    table.iter().find(|(n, _)| *n == name).map(|(_, c)| *c)
}
fn controller_class(e: &Element) -> Option<&'static str> {
    lookup(CONTROLLERS, &e.name)
}
fn view_class(e: &Element) -> Option<&'static str> {
    lookup(VIEWS, &e.name)
}

/// Elements that carry no runtime object and are skipped wherever they appear.
#[allow(dead_code)]
const IGNORED: &[&str] = &[
    "rect",
    "point",
    "size",
    "inset",
    "edgeInsets",
    "directionalEdgeInsets",
    "autoresizingMask",
    "color",
    "fontDescription",
    "nil",
    "constraints",
    "subviews",
    "connections",
    "state",
    "textInputTraits",
    "userDefinedRuntimeAttributes",
    "accessibility",
    "viewLayoutGuide",
    "freeformSimulatedSizeMetrics",
    "simulatedStatusBarMetrics",
    "simulatedTopBarMetrics",
    "simulatedBottomBarMetrics",
    "simulatedNavigationBarMetrics",
    "simulatedTabBarMetrics",
    "simulatedScreenMetrics",
    "simulatedOrientationMetrics",
    "variation",
    "mask",
    "segments",
    "prototypes",
    "cells",
    "items",
    "buttonConfiguration",
    "imageReference",
    "preferredSymbolConfiguration",
    "attributedString",
    "string",
    "offsetWrapper",
    "real",
    "integer",
    "boolean",
    "keyCommands",
    "dataDetectorType",
    "date",
    "locale",
    "tabBarAppearance",
    "navigationBarAppearance",
    "toolbarAppearance",
    "accessibilityTraits",
    "customFonts",
    "backgroundConfiguration",
    "layoutGuides",
    "sections",
    "contentConfiguration",
    "imageView",
    "label",
    "behavior",
    "standardAppearance",
    "scrollEdgeAppearance",
    "compactAppearance",
    "barButtonItem",
    "navigationItem",
    "tabBarItem",
    "collectionViewFlowLayout",
    "collectionViewLayout",
    "searchBar",
    "tabBar",
    "navigationBar",
    "toolbar",
    "view",
    "tableViewCellContentView",
    "collectionViewCellContentView",
    "wkWebViewConfiguration",
    "audiovisualMediaTypes",
    "fontDescriptor",
    "symbolConfiguration",
    "mutableArray",
    "textAttributes",
];

// ------------------------------------------------------------------ the compiler

struct Compiler<'d> {
    doc: &'d Element,
    by_id: HashMap<String, &'d Element>,
    parent_of: HashMap<String, String>,
    module: String,
    storyboard: bool,
    named_colors: HashMap<String, &'d Element>,
    system_colors: HashMap<String, &'d Element>,
    /// Labels a styled table cell uses as its textLabel or detailTextLabel.
    cell_labels: HashSet<String>,
}

/// A reference across nibs: an IB object id, or a segue template.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Ref {
    Obj(String),
    Segue(String),
}

struct Nib {
    a: Archive,
    local: HashMap<Ref, Id>,
    upstream: Vec<(String, Ref)>,
    upstream_id: HashMap<Ref, Id>,
    top: Vec<Id>,
    /// Top-level objects that follow the others (a static table's data source).
    late_top: Vec<Id>,
    all: Vec<Id>,
    connections: Vec<Id>,
    kv: Vec<Id>,
    access: Vec<Id>,
    files_owner: Id,
    first_responder: Id,
    owner_ref: Option<Ref>,
    strings: HashMap<String, Id>,
    outlet_collections: BTreeMap<(Id, String), (Vec<Id>, String)>,
}

impl Nib {
    fn new(owner_ref: Option<Ref>) -> Nib {
        let mut a = Archive::new();
        let files_owner = a.add("UIProxyObject");
        let s = a.string("IBFilesOwner");
        a.obj(files_owner, "UIProxiedObjectIdentifier", s);
        let first_responder = a.add("UIProxyObject");
        let s = a.string("IBFirstResponder");
        a.obj(first_responder, "UIProxiedObjectIdentifier", s);
        Nib {
            a,
            local: HashMap::new(),
            upstream: Vec::new(),
            upstream_id: HashMap::new(),
            top: vec![files_owner, first_responder],
            late_top: Vec::new(),
            all: vec![files_owner, first_responder],
            connections: Vec::new(),
            kv: Vec::new(),
            access: Vec::new(),
            files_owner,
            first_responder,
            owner_ref,
            strings: HashMap::new(),
            outlet_collections: BTreeMap::new(),
        }
    }

    fn shared_string(&mut self, s: &str) -> Id {
        if let Some(id) = self.strings.get(s) {
            return *id;
        }
        let id = self.a.string(s);
        self.strings.insert(s.to_string(), id);
        id
    }

    /// The archive object for a reference: local, the File's Owner, or an
    /// upstream placeholder the loader fills in.
    fn resolve(&mut self, r: &Ref) -> Id {
        if let Some(id) = self.local.get(r) {
            return *id;
        }
        if self.owner_ref.as_ref() == Some(r) {
            return self.files_owner;
        }
        if let Ref::Obj(id) = r {
            match id.as_str() {
                "-1" => return self.files_owner,
                "-2" => return self.first_responder,
                _ => {}
            }
        }
        if let Some(id) = self.upstream_id.get(r) {
            return *id;
        }
        let name = format!("UpstreamPlaceholder-{}", self.upstream.len() + 1);
        let p = self.a.add("UIProxyObject");
        let s = self.a.string(&name);
        self.a.obj(p, "UIProxiedObjectIdentifier", s);
        self.upstream.push((name, r.clone()));
        self.upstream_id.insert(r.clone(), p);
        p
    }

    fn outlet(&mut self, label: &str, source: Id, dest: Id) {
        let c = self.a.add("UIRuntimeOutletConnection");
        let l = self.shared_string(label);
        self.a.obj(c, "UILabel", l);
        self.a.obj(c, "UISource", source);
        self.a.obj(c, "UIDestination", dest);
        self.connections.push(c);
    }

    fn event(&mut self, label: &str, source: Id, dest: Id, mask: Option<i64>) {
        let c = self.a.add("UIRuntimeEventConnection");
        let l = self.shared_string(label);
        self.a.obj(c, "UILabel", l);
        self.a.obj(c, "UISource", source);
        self.a.obj(c, "UIDestination", dest);
        if let Some(m) = mask {
            self.a.int(c, "UIEventMask", m);
        }
        self.connections.push(c);
    }

    fn finish(mut self) -> Vec<u8> {
        for ((source, label), (items, class)) in std::mem::take(&mut self.outlet_collections) {
            let c = self.a.add("UIRuntimeOutletCollectionConnection");
            let l = self.shared_string(&label);
            self.a.obj(c, "UILabel", l);
            self.a.obj(c, "UISource", source);
            let arr = self.a.array("NSMutableArray", &items);
            self.a.obj(c, "UIDestination", arr);
            self.a.str_key(c, "runtimeCollectionClassName", &class);
            self.a.boolean(c, "addsContentToExistingCollection", false);
            self.connections.push(c);
        }
        // Upstream proxies go first among the top-level objects, after the two standard proxies.
        let ups: Vec<Id> = self
            .upstream
            .iter()
            .map(|(_, r)| self.upstream_id[r])
            .collect();
        let mut top: Vec<Id> = self.top[..2].to_vec();
        top.extend(&ups);
        top.extend(self.top[2..].iter().copied().filter(|t| !ups.contains(t)));
        top.extend(&self.late_top);
        let mut all: Vec<Id> = self.all[..2].to_vec();
        all.extend(&ups);
        all.extend(self.all[2..].iter().copied().filter(|t| !ups.contains(t)));
        let mut seen = HashSet::new();
        all.retain(|x| seen.insert(*x));
        let a = &mut self.a;
        let top_arr = a.array("NSArray", &top);
        let all_arr = a.array("NSArray", &all);
        let conn = a.array("NSArray", &self.connections);
        let empty = a.array("NSArray", &[]);
        let access = if self.access.is_empty() {
            empty
        } else {
            a.array("NSArray", &self.access)
        };
        let kv = if self.kv.is_empty() {
            empty
        } else {
            a.array("NSArray", &self.kv)
        };
        a.obj(0, "UINibTopLevelObjectsKey", top_arr);
        a.obj(0, "UINibObjectsKey", all_arr);
        a.obj(0, "UINibConnectionsKey", conn);
        a.obj(0, "UINibVisibleWindowsKey", empty);
        a.obj(0, "UINibAccessibilityConfigurationsKey", access);
        a.obj(0, "UINibTraitStorageListsKey", empty);
        a.obj(0, "UINibKeyValuePairsKey", kv);
        a.int(0, "IBUINibLNEVersionKey", 1);
        self.a.encode()
    }
}

/// Everything below `e` (inclusive) that becomes an archive object, by IB id,
/// stopping at nested nib boundaries (prototype cells).
fn collect_ids<'d>(e: &'d Element, out: &mut Vec<&'d Element>, stop_cells: bool, is_root: bool) {
    if !is_root
        && stop_cells
        && (e.name == "tableViewCell"
            || e.name == "collectionViewCell"
            || e.name == "collectionReusableView")
    {
        return;
    }
    if e.attr("id").is_some() && is_object_element(e) {
        out.push(e);
    }
    // A static table's cells live in the table's own nib, not in cell nibs.
    let stop = stop_cells && !(e.name == "tableView" && e.attr("dataMode") == Some("static"));
    for c in &e.children {
        collect_ids(c, out, stop, false);
    }
}

fn is_object_element(e: &Element) -> bool {
    view_class(e).is_some()
        || controller_class(e).is_some()
        || lookup(GESTURES, &e.name).is_some()
        || matches!(
            e.name.as_str(),
            "constraint"
                | "barButtonItem"
                | "navigationItem"
                | "tabBarItem"
                | "collectionViewFlowLayout"
                | "viewLayoutGuide"
        )
}

fn mangle(module: &str, class: &str) -> String {
    if class.contains('.') {
        // Already module-qualified (Module.Class) or nested: mangle each component.
        let parts: Vec<&str> = class.split('.').collect();
        let mut s = format!("_TtC{}", "C".repeat(parts.len().saturating_sub(2)));
        for p in parts {
            s.push_str(&format!("{}{p}", p.len()));
        }
        return s;
    }
    format!("_TtC{}{}{}{}", module.len(), module, class.len(), class)
}

impl<'d> Compiler<'d> {
    fn new(doc: &'d Element, module: &str, storyboard: bool) -> Compiler<'d> {
        let mut by_id = HashMap::new();
        let mut parent_of = HashMap::new();
        fn index<'d>(
            e: &'d Element,
            parent: Option<&str>,
            by_id: &mut HashMap<String, &'d Element>,
            parent_of: &mut HashMap<String, String>,
        ) {
            let mut p = parent.map(str::to_string);
            if let Some(id) = e.attr("id") {
                by_id.insert(id.to_string(), e);
                if let Some(pp) = &p {
                    parent_of.insert(id.to_string(), pp.clone());
                }
                p = Some(id.to_string());
            }
            for c in &e.children {
                index(c, p.as_deref(), by_id, parent_of);
            }
        }
        index(doc, None, &mut by_id, &mut parent_of);
        let mut named_colors = HashMap::new();
        let mut system_colors = HashMap::new();
        if let Some(res) = doc.child("resources") {
            for c in &res.children {
                match c.name.as_str() {
                    "namedColor" => {
                        if let (Some(n), Some(col)) = (c.attr("name"), c.child("color")) {
                            named_colors.insert(n.to_string(), col);
                        }
                    }
                    "systemColor" => {
                        if let (Some(n), Some(col)) = (c.attr("name"), c.child("color")) {
                            system_colors.insert(n.to_string(), col);
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut cell_labels = HashSet::new();
        doc.walk(&mut |x| {
            if x.name == "tableViewCell" {
                for k in ["textLabel", "detailTextLabel"] {
                    if let Some(i) = x.attr(k) {
                        cell_labels.insert(i.to_string());
                    }
                }
            }
            if x.name == "label"
                && matches!(x.attr("key"), Some("textLabel" | "detailTextLabel"))
                && let Some(i) = x.attr("id")
            {
                cell_labels.insert(i.to_string());
            }
        });
        Compiler {
            doc,
            by_id,
            parent_of,
            module: module.to_string(),
            storyboard,
            named_colors,
            system_colors,
            cell_labels,
        }
    }

    fn class_name(&self, e: &Element) -> Option<String> {
        let custom = e.attr("customClass")?;
        let module = match (e.attr("customModule"), e.attr("customModuleProvider")) {
            (Some(m), _) => Some(m.to_string()),
            (None, Some("target")) => Some(self.module.clone()),
            _ => None,
        };
        Some(match module {
            Some(m) if !m.is_empty() => mangle(&m, custom),
            _ => custom.to_string(),
        })
    }

    /// Create the archive object for an element with its class (or a class
    /// swapper for custom classes); keys are filled in later.
    fn alloc(&self, nib: &mut Nib, e: &Element) -> Id {
        let base = view_class(e)
            .or_else(|| controller_class(e))
            .or_else(|| lookup(GESTURES, &e.name))
            .unwrap_or(match e.name.as_str() {
                "constraint" => "NSLayoutConstraint",
                "barButtonItem" => "UIBarButtonItem",
                "navigationItem" => "UINavigationItem",
                "tabBarItem" => "UITabBarItem",
                "collectionViewFlowLayout" => "UICollectionViewFlowLayout",
                "viewLayoutGuide" => "UILayoutGuide",
                _ => "NSObject",
            });
        let class = if e.attr("customClass").is_some()
            && e.name != "constraint"
            && e.name != "viewLayoutGuide"
        {
            "UIClassSwapper"
        } else if e.name == "label" && e.attr("id").is_some_and(|i| self.cell_labels.contains(i)) {
            // A styled cell's own label, as UITableViewCell creates it.
            "UITableViewLabel"
        } else {
            base
        };
        let id = nib.a.add(class);
        if let Some(i) = e.attr("id") {
            nib.local.insert(Ref::Obj(i.to_string()), id);
        }
        id
    }

    fn finish_class(&self, nib: &mut Nib, id: Id, e: &Element, base: &str) {
        if let Some(cn) = self.class_name(e) {
            nib.a.str_key(id, "UIClassName", &cn);
            nib.a.str_key(id, "UIOriginalClassName", base);
        }
    }

    fn text(&self, nib: &mut Nib, value: &str, owner: &Element, prop: &str) -> Id {
        if self.storyboard {
            let key = format!("{}.{prop}", owner.attr("id").unwrap_or(""));
            nib.a.localizable(value, &key)
        } else {
            nib.a.string(value)
        }
    }

    // ------------------------------------------------------------- colours & fonts

    fn color(&self, nib: &mut Nib, c: &Element) -> R<Id> {
        colors::encode(nib, c, &self.named_colors, &self.system_colors)
    }

    fn keyed_color(&self, nib: &mut Nib, e: &Element, key: &str) -> R<Option<Id>> {
        match e
            .children
            .iter()
            .find(|c| c.name == "color" && c.attr("key") == Some(key))
        {
            Some(c) => Ok(Some(self.color(nib, c)?)),
            None => Ok(None),
        }
    }

    fn system_label_color(&self, nib: &mut Nib) -> Id {
        colors::system(nib, "labelColor", None)
    }

    fn font(&self, nib: &mut Nib, fd: Option<&Element>, default_size: f64) -> R<Id> {
        let a = &mut nib.a;
        let id = a.add("UIFont");
        let fd_type = fd.and_then(|f| f.attr("type"));
        let style = fd.and_then(|f| f.attr("style"));
        let size = fd
            .and_then(|f| f.attr("pointSize"))
            .and_then(|v| v.parse().ok())
            .unwrap_or(default_size);
        if let Some(style) = style {
            let name = if style.contains("Headline") {
                ".SFUI-Semibold"
            } else {
                ".SFUI-Regular"
            };
            let n = a.string(name);
            a.obj(id, "UIFontName", n);
            a.str_key(id, "UIIBTextStyle", style);
            a.f64(id, "UIFontPointSize", 0.0);
            a.nil(id, "UIFontTextStyleForScaling");
            a.f64(id, "UIFontPointSizeForScaling", 0.0);
            a.f64(id, "UIFontMaximumPointSizeAfterScaling", 0.0);
            a.int(
                id,
                "UIFontTraits",
                if style.contains("Headline") { 2 } else { 0 },
            );
            a.boolean(id, "UISystemFont", true);
            a.obj(id, "NSName", n);
            a.f64(id, "NSSize", 17.0);
            return Ok(id);
        }
        if let Some(name) = fd.and_then(|f| f.attr("name")) {
            let n = a.string(name);
            a.obj(id, "UIFontName", n);
            let desc = a.add("UIFontDescriptor");
            let k1 = a.string("NSFontNameAttribute");
            let v1 = a.string(name);
            let k2 = a.string("NSFontSizeAttribute");
            let v2 = a.number_f64(size);
            let attrs = a.dict("NSDictionary", &[(k1, v1), (k2, v2)]);
            a.obj(desc, "UIFontDescriptorAttributes", attrs);
            a.int(desc, "UIFontDescriptorOptions", 2147483648);
            a.obj(id, "UIFontDescriptor", desc);
            a.f64(id, "UIFontPointSize", size);
            a.nil(id, "UIFontTextStyleForScaling");
            a.f64(id, "UIFontPointSizeForScaling", 0.0);
            a.f64(id, "UIFontMaximumPointSizeAfterScaling", 0.0);
            a.int(id, "UIFontTraits", 0);
            a.boolean(id, "UISystemFont", false);
            a.obj(id, "NSName", n);
            a.f64(id, "NSSize", size);
            return Ok(id);
        }
        let weight = match fd_type {
            Some("boldSystem") => "boldSystem",
            Some("italicSystem") => "italic",
            _ => fd.and_then(|f| f.attr("weight")).unwrap_or("regular"),
        };
        let (name, usage, traits) = match weight {
            "ultraLight" => (".SFUI-Ultralight", "CTFontUltraLightUsage", 8),
            "thin" => (".SFUI-Thin", "CTFontThinUsage", 8),
            "light" => (".SFUI-Light", "CTFontLightUsage", 8),
            "medium" => (".SFUI-Medium", "CTFontMediumUsage", 0),
            "semibold" => (".SFUI-Semibold", "CTFontDemiUsage", 2),
            "bold" => (".SFUI-Bold", "CTFontBoldUsage", 2),
            "boldSystem" => (".SFUI-Bold", "CTFontEmphasizedUsage", 2),
            "heavy" => (".SFUI-Heavy", "CTFontHeavyUsage", 2),
            "black" => (".SFUI-Black", "CTFontBlackUsage", 2),
            "italic" => (".SFUI-RegularItalic", "CTFontObliqueUsage", 1),
            _ => (".SFUI-Regular", "CTFontRegularUsage", 0),
        };
        let n = a.string(name);
        a.obj(id, "UIFontName", n);
        let desc = a.add("UIFontDescriptor");
        let mut pairs = Vec::new();
        if weight == "italic" {
            let k = a.string("NSCTFontTraitsAttribute");
            let tk = a.string("NSCTFontSymbolicTrait");
            let tv = a.number_int(1);
            let td = a.dict("NSDictionary", &[(tk, tv)]);
            pairs.push((k, td));
        }
        let k = a.string("NSCTFontUIUsageAttribute");
        let v = a.string(usage);
        pairs.push((k, v));
        if weight == "boldSystem" {
            let k = a.string("NSCTFontUIUsageOverrideAttribute");
            let v = a.string("CTFontBoldUsage");
            pairs.push((k, v));
        }
        let k = a.string("NSFontSizeAttribute");
        let v = a.number_f64(size);
        pairs.push((k, v));
        let attrs = a.dict(
            if weight == "boldSystem" {
                "NSMutableDictionary"
            } else {
                "NSDictionary"
            },
            &pairs,
        );
        a.obj(desc, "UIFontDescriptorAttributes", attrs);
        a.int(desc, "UIFontDescriptorOptions", 2147517444);
        a.obj(id, "UIFontDescriptor", desc);
        a.f64(id, "UIFontPointSize", size);
        a.nil(id, "UIFontTextStyleForScaling");
        a.f64(id, "UIFontPointSizeForScaling", 0.0);
        a.f64(id, "UIFontMaximumPointSizeAfterScaling", 0.0);
        a.int(id, "UIFontTraits", traits);
        a.boolean(id, "UISystemFont", true);
        a.obj(id, "NSName", n);
        a.f64(id, "NSSize", size);
        Ok(id)
    }

    fn image(&self, nib: &mut Nib, name: &str, system: bool) -> Id {
        let a = &mut nib.a;
        let id = a.add("UIImageNibPlaceholder");
        a.f32(id, "UIImageWidth", if system { 0.0 } else { 1.0 });
        a.f32(id, "UIImageHeight", if system { 0.0 } else { 1.0 });
        let n = a.string(name);
        a.obj(id, "UIResourceName", n);
        if system {
            a.obj(id, "UISystemSymbolResourceName", n);
        } else {
            a.nil(id, "UISystemSymbolResourceName");
        }
        a.nil(id, "UISymbolImageConfiguration");
        a.nil(id, "UIResourceCatalogName");
        id
    }

    fn image_attr(&self, nib: &mut Nib, e: &Element, attr: &str) -> Option<Id> {
        let name = e.attr(attr)?;
        let system = e.attr("catalog") == Some("system")
            || e.children.iter().any(|c| {
                c.name == "imageReference"
                    && c.attr("catalog") == Some("system")
                    && c.attr("image") == Some(name)
            });
        Some(self.image(nib, name, system))
    }

    // ------------------------------------------------------------- views

    fn frame(e: &Element) -> (f64, f64, f64, f64) {
        match e
            .children
            .iter()
            .find(|c| c.name == "rect" && c.attr("key") == Some("frame"))
        {
            Some(r) => (
                f(r, "x").unwrap_or(0.0),
                f(r, "y").unwrap_or(0.0),
                f(r, "width").unwrap_or(0.0),
                f(r, "height").unwrap_or(0.0),
            ),
            None => (0.0, 0.0, 0.0, 0.0),
        }
    }

    fn autoresizing(e: &Element) -> i64 {
        match e.children.iter().find(|c| c.name == "autoresizingMask") {
            Some(m) => {
                let mut v = 0;
                for (k, bit) in [
                    ("flexibleMinX", 1),
                    ("widthSizable", 2),
                    ("flexibleMaxX", 4),
                    ("flexibleMinY", 8),
                    ("heightSizable", 16),
                    ("flexibleMaxY", 32),
                ] {
                    if yes(m, k) {
                        v |= bit;
                    }
                }
                match e.name.as_str() {
                    "navigationBar" if v == 0 => 2,
                    "tabBar" | "toolbar" if v == 0 => 10,
                    _ => v,
                }
            }
            None => 36,
        }
    }

    fn content_mode(v: &str) -> i64 {
        match v {
            "scaleToFill" => 0,
            "scaleAspectFit" => 1,
            "scaleAspectFill" => 2,
            "redraw" => 3,
            "center" => 4,
            "top" => 5,
            "bottom" => 6,
            "left" => 7,
            "right" => 8,
            "topLeft" => 9,
            "topRight" => 10,
            "bottomLeft" => 11,
            "bottomRight" => 12,
            _ => 0,
        }
    }

    /// Encode a view subtree (allocation already done for the nib's subtree).
    fn view(&self, nib: &mut Nib, e: &Element) -> R<Id> {
        let base = view_class(e).ok_or_else(|| format!("<{}> is not a supported view", e.name))?;
        let id = match e
            .attr("id")
            .and_then(|i| nib.local.get(&Ref::Obj(i.to_string())).copied())
        {
            Some(i) => i,
            None => self.alloc(nib, e),
        };
        nib.all.push(id);
        let (x, y, w, h) = Self::frame(e);
        nib.a.doubles(id, "UIBounds", &[0.0, 0.0, w, h]);
        nib.a.doubles(id, "UICenter", &[x + w / 2.0, y + h / 2.0]);
        // Subviews (cells and content views are special-cased by their owners).
        let mut subview_ids = Vec::new();
        let content_view = e.children.iter().find(|c| {
            (c.name == "tableViewCellContentView"
                || c.name == "collectionViewCellContentView"
                || c.name == "view")
                && c.attr("key") == Some("contentView")
        });
        if let Some(cv) = content_view {
            subview_ids.push(self.view(nib, cv)?);
        }
        if let Some(subs) = e.child("subviews") {
            for s in &subs.children {
                if view_class(s).is_some() {
                    subview_ids.push(self.view(nib, s)?);
                } else {
                    return Err(format!(
                        "unsupported view <{}> (id {})",
                        s.name,
                        s.attr("id").unwrap_or("?")
                    ));
                }
            }
        }
        if !subview_ids.is_empty() {
            let arr = nib.a.array("NSMutableArray", &subview_ids);
            nib.a.obj(id, "UISubviews", arr);
        }
        if let Some(c) = self.keyed_color(nib, e, "backgroundColor")? {
            nib.a.obj(id, "UIBackgroundColor", c);
        }
        let a = &mut nib.a;
        a.boolean(id, "UIDeepDrawRect", true);
        if !no(e, "opaque") {
            a.boolean(id, "UIOpaque", true);
        }
        if yes(e, "hidden") {
            a.boolean(id, "UIHidden", true);
        }
        if let Some(t) = e.attr("tag").and_then(|v| v.parse::<i64>().ok()) {
            a.int(id, "UITag", t);
        }
        if no(e, "userInteractionEnabled") {
            a.boolean(id, "UIUserInteractionDisabled", true);
        }
        if yes(e, "multipleTouchEnabled") {
            a.boolean(id, "UIMultipleTouchEnabled", true);
        }
        if no(e, "clearsContextBeforeDrawing") {
            a.boolean(id, "UIClearsContextBeforeDrawing", false);
        }
        a.boolean(id, "UIAutoresizeSubviews", true);
        a.int(id, "UIAutoresizingMask", Self::autoresizing(e));
        if let Some(al) = f(e, "alpha") {
            a.f32(id, "UIAlpha", al);
        }
        if let Some(cm) = e.attr("contentMode") {
            let m = Self::content_mode(cm);
            if m != 0 {
                a.int(id, "UIContentMode", m);
            }
        }
        if yes(e, "clipsSubviews") {
            a.boolean(id, "UIClipsToBounds", true);
        }
        if let Some(c) = self.keyed_color(nib, e, "tintColor")? {
            nib.a.obj(id, "UITintColor", c);
        }
        if no(e, "translatesAutoresizingMaskIntoConstraints") {
            nib.a.boolean(
                id,
                "UIViewDoesNotTranslateAutoresizingMaskIntoConstraints",
                true,
            );
        }
        if let Some(cs) = e.child("constraints") {
            let mut ids = Vec::new();
            for c in cs.children_named("constraint") {
                ids.push(self.constraint(nib, c, e)?);
            }
            if !ids.is_empty() {
                let arr = nib.a.array("NSMutableArray", &ids);
                nib.a.obj(id, "UIViewAutolayoutConstraints", arr);
            }
        }
        let hh = e.attr("horizontalHuggingPriority");
        let vh = e.attr("verticalHuggingPriority");
        if hh.is_some()
            || vh.is_some()
            || matches!(
                base,
                "UISlider"
                    | "UISegmentedControl"
                    | "UIPageControl"
                    | "UIToolbar"
                    | "UINavigationBar"
                    | "UITabBar"
            )
        {
            let s = format!("{{{}, {}}}", hh.unwrap_or("250"), vh.unwrap_or("250"));
            nib.a.str_key(id, "UIViewContentHuggingPriority", &s);
        }
        let hc = e.attr("horizontalCompressionResistancePriority");
        let vc = e.attr("verticalCompressionResistancePriority");
        if hc.is_some() || vc.is_some() {
            let s = format!("{{{}, {}}}", hc.unwrap_or("750"), vc.unwrap_or("750"));
            nib.a
                .str_key(id, "UIViewContentCompressionResistancePriority", &s);
        }
        if yes(e, "preservesSuperviewLayoutMargins") {
            nib.a.boolean(id, "UIViewPreservesSuperviewMargins", true);
            // Every edge (top, left, bottom, right), as ibtool archives it.
            nib.a.int(id, "UIViewPreservesSpecificSuperviewMargins", 15);
        }
        if no(e, "insetsLayoutMarginsFromSafeArea") {
            nib.a.int(id, "UIViewInsetsLayoutMarginsFromSafeArea", 0);
        }
        // The safe area guide, when constraints reference it (the keyboard
        // and scroll view guides are not listed; UIKit recreates them).
        let guides: Vec<Id> = e
            .children_named("viewLayoutGuide")
            .filter(|g| g.attr("key") == Some("safeArea"))
            .filter_map(|g| {
                g.attr("id")
                    .and_then(|i| nib.local.get(&Ref::Obj(i.to_string())).copied())
            })
            .filter(|gid| {
                nib.a.objects[*gid]
                    .1
                    .iter()
                    .any(|(k, _)| k == "UILayoutGuideIdentifier")
            })
            .collect();
        if !guides.is_empty() {
            let arr = nib.a.array("NSMutableArray", &guides);
            nib.a.obj(id, "UIViewLayoutGuides", arr);
        }
        nib.a.int(id, "UIViewSemanticContentAttribute", 0);
        nib.a.nil(id, "UIViewLargeContentStoredProperties");
        self.view_specific(nib, id, e, base, &subview_ids)?;
        self.finish_class(nib, id, e, base);
        self.runtime_attributes(nib, id, e)?;
        self.accessibility(nib, id, e);
        Ok(id)
    }

    fn view_specific(
        &self,
        nib: &mut Nib,
        id: Id,
        e: &Element,
        base: &str,
        subviews: &[Id],
    ) -> R<()> {
        match base {
            "UILabel" => {
                let t = e.attr("text").unwrap_or("");
                let s = self.text(nib, t, e, "text");
                nib.a.obj(id, "UIText", s);
                let font = self.font(nib, e.keyed("fontDescription", "fontDescription"), 17.0)?;
                nib.a.obj(id, "UIFont", font);
                let color = match self.keyed_color(nib, e, "textColor")? {
                    Some(c) => c,
                    None => self.system_label_color(nib),
                };
                nib.a.obj(id, "UITextColor", color);
                nib.a.doubles(id, "UIShadowOffset", &[0.0, -1.0]);
                if let Some(n) = e.attr("numberOfLines").and_then(|v| v.parse::<i64>().ok())
                    && n != 1
                {
                    nib.a.int(id, "UINumberOfLines", n);
                }
                if yes(e, "adjustsFontSizeToFit") {
                    nib.a.boolean(id, "UIAdjustsFontSizeToFit", true);
                }
                if yes(e, "adjustsFontForContentSizeCategory") {
                    nib.a
                        .boolean(id, "UIAdjustsFontForContentSizeCategory", true);
                }
                if let Some(lb) = e.attr("lineBreakMode") {
                    let m = line_break(lb);
                    if m != 4 {
                        nib.a.int(id, "UILineBreakMode", m);
                    }
                }
                nib.a.int(
                    id,
                    "UITextAlignment",
                    text_alignment(e.attr("textAlignment")),
                );
                nib.a
                    .boolean(id, "UIDisableUpdateTextColorOnTraitCollectionChange", false);
                if let Some(ms) = f(e, "minimumScaleFactor") {
                    nib.a.f32(id, "UIMinimumScaleFactor", ms);
                }
                if e.child("attributedString").is_some() {
                    // Attributed text: the plain characters are used.
                    let text: String = e
                        .child("attributedString")
                        .unwrap()
                        .children_named("fragment")
                        .filter_map(|f| {
                            f.attr("content")
                                .map(str::to_string)
                                .or_else(|| f.child("string").map(|s| s.text.clone()))
                        })
                        .collect();
                    let s = self.text(nib, &text, e, "text");
                    nib.a.objects[id].1.retain(|(k, _)| k != "UIText");
                    nib.a.obj(id, "UIText", s);
                }
            }
            "UIImageView" => {
                if let Some(img) = self.image_attr(nib, e, "image") {
                    nib.a.obj(id, "UIImage", img);
                }
                if let Some(img) = self.image_attr(nib, e, "highlightedImage") {
                    nib.a.obj(id, "UIHighlightedImage", img);
                }
            }
            "UIStackView" => {
                let arr = nib.a.array("NSArray", subviews);
                nib.a
                    .doubles(id, "UIViewLayoutMargins", &[0.0, 0.0, 0.0, 0.0]);
                nib.a.obj(id, "UIStackViewArrangedSubviews", arr);
                nib.a.int(
                    id,
                    "UIStackViewAxis",
                    if e.attr("axis") == Some("vertical") {
                        1
                    } else {
                        0
                    },
                );
                nib.a.int(
                    id,
                    "UIStackViewDistribution",
                    match e.attr("distribution") {
                        Some("fillEqually") => 1,
                        Some("fillProportionally") => 2,
                        Some("equalSpacing") => 3,
                        Some("equalCentering") => 4,
                        _ => 0,
                    },
                );
                nib.a.int(
                    id,
                    "UIStackViewAlignment",
                    match e.attr("alignment") {
                        Some("leading") | Some("top") => 1,
                        Some("firstBaseline") => 2,
                        Some("center") => 3,
                        Some("trailing") | Some("bottom") => 4,
                        Some("lastBaseline") => 5,
                        _ => 0,
                    },
                );
                nib.a
                    .f64(id, "UIStackViewSpacing", f(e, "spacing").unwrap_or(0.0));
                nib.a.boolean(
                    id,
                    "UIStackViewBaselineRelative",
                    yes(e, "baselineRelativeArrangement"),
                );
                nib.a.boolean(
                    id,
                    "UIStackViewLayoutMarginsRelative",
                    yes(e, "layoutMarginsRelativeArrangement"),
                );
            }
            "UIButton" => self.button(nib, id, e)?,
            "UIScrollView" | "UITableView" | "UICollectionView" | "UITextView" => {
                self.scroll(nib, id, e);
                match base {
                    "UITableView" => self.table(nib, id, e)?,
                    "UICollectionView" => self.collection(nib, id, e)?,
                    "UITextView" => {
                        let t = e.attr("text").unwrap_or("");
                        let s = self.text(nib, t, e, "text");
                        nib.a.obj(id, "UIText", s);
                        let font =
                            self.font(nib, e.keyed("fontDescription", "fontDescription"), 12.0)?;
                        nib.a.obj(id, "UIFont", font);
                        let color = match self.keyed_color(nib, e, "textColor")? {
                            Some(c) => c,
                            None => self.system_label_color(nib),
                        };
                        nib.a.obj(id, "UITextColor", color);
                        nib.a.int(
                            id,
                            "UITextAlignment",
                            text_alignment(e.attr("textAlignment")),
                        );
                        if no(e, "editable") {
                            nib.a.boolean(id, "UIEditable", false);
                        }
                        if no(e, "selectable") {
                            nib.a.boolean(id, "UISelectable", false);
                        }
                        self.text_traits(nib, id, e);
                    }
                    _ => {}
                }
            }
            "UITableViewCell" => {
                if let Some(r) = e.attr("reuseIdentifier") {
                    nib.a.str_key(id, "UIReuseIdentifier", r);
                }
                let acc = match e.attr("accessoryType") {
                    Some("disclosureIndicator") => 1,
                    Some("detailDisclosureButton") => 2,
                    Some("checkmark") => 3,
                    Some("detailButton") => 4,
                    _ => 0,
                };
                if acc != 0 {
                    nib.a.int(id, "UIAccessoryType", acc);
                }
                if let Some(s) = e.attr("selectionStyle") {
                    let v = match s {
                        "none" => 0,
                        "blue" => 1,
                        "gray" => 2,
                        _ => 3,
                    };
                    if v != 3 {
                        nib.a.int(id, "UISelectionStyle", v);
                    }
                }
                nib.a.f32(
                    id,
                    "UIIndentationWidth",
                    f(e, "indentationWidth").unwrap_or(10.0),
                );
                nib.a.nil(id, "UISystemBackgroundView");
                nib.a.nil(id, "UIContentConfigurationView");
                if let Some(cv) = subviews.first() {
                    nib.a.obj(id, "UIContentView", *cv);
                }
                let style = match e.attr("style") {
                    Some("IBUITableViewCellStyleValue1") => 1,
                    Some("IBUITableViewCellStyleValue2") => 2,
                    Some("IBUITableViewCellStyleSubtitle") => 3,
                    _ => 0,
                };
                if style != 0 {
                    nib.a.int(id, "UITableViewCellStyle", style);
                }
                // Built-in labels and image view of styled cells.
                let mut builtin = |key: &str, archive_key: &str| -> R<()> {
                    // Current Xcode names them on the cell (textLabel="id"); older
                    // documents key the subview itself.
                    let found = e.attr(key).or_else(|| {
                        e.child("tableViewCellContentView")
                            .and_then(|cv| cv.child("subviews"))
                            .and_then(|s| s.children.iter().find(|c| c.attr("key") == Some(key)))
                            .and_then(|f| f.attr("id"))
                    });
                    match found.and_then(|i| nib.local.get(&Ref::Obj(i.to_string())).copied()) {
                        Some(x) => nib.a.obj(id, archive_key, x),
                        None => nib.a.nil(id, archive_key),
                    }
                    Ok(())
                };
                builtin("textLabel", "UITextLabel")?;
                builtin("detailTextLabel", "UIDetailTextLabel")?;
                builtin("imageView", "UIImageView")?;
            }
            "UICollectionViewCell" | "UICollectionReusableView" => {
                if let Some(r) = e.attr("reuseIdentifier") {
                    nib.a.str_key(id, "UIReuseIdentifier", r);
                }
                if base == "UICollectionViewCell" {
                    nib.a.nil(id, "UISystemBackgroundView");
                    nib.a.nil(id, "UIContentConfigurationView");
                    if let Some(cv) = subviews.first() {
                        nib.a.obj(id, "UIContentView", *cv);
                    }
                }
            }
            "UISwitch" => {
                nib.a.boolean(id, "UISwitchEnabled", true);
                nib.a.boolean(id, "UISwitchOn", yes(e, "on"));
                if let Some(c) = self.keyed_color(nib, e, "onTintColor")? {
                    nib.a.obj(id, "UIOnTintColor", c);
                }
            }
            "UISlider" => {
                nib.a.f32(id, "UIValue", f(e, "value").unwrap_or(0.5));
                if let Some(v) = f(e, "minValue")
                    && v != 0.0
                {
                    nib.a.f32(id, "UIMinValue", v);
                }
                if let Some(v) = f(e, "maxValue")
                    && v != 1.0
                {
                    nib.a.f32(id, "UIMaxValue", v);
                }
                nib.a.int(id, "UIBehavioralStyle", 0);
                self.control(nib, id, e);
            }
            "UIStepper" => {
                for (attr, key, default) in [
                    ("value", "UIValue", 0.0),
                    ("minimumValue", "UIMinimumValue", 0.0),
                    ("maximumValue", "UIMaximumValue", 100.0),
                    ("stepValue", "UIStepValue", 1.0),
                ] {
                    if let Some(v) = f(e, attr)
                        && v != default
                    {
                        nib.a.f64(id, key, v);
                    }
                }
            }
            "UISegmentedControl" => {
                self.control(nib, id, e);
                let mut segs = Vec::new();
                if let Some(ss) = e.child("segments") {
                    for (i, s) in ss.children_named("segment").enumerate() {
                        let seg = nib.a.add("UISegment");
                        let title = s.attr("title").unwrap_or("");
                        let t = self.text(nib, title, e, &format!("segmentTitles[{i}]"));
                        nib.a.obj(seg, "UISegmentInfo", t);
                        if let Some(img) = self.image_attr(nib, s, "image") {
                            nib.a.objects[seg].1.retain(|(k, _)| k != "UISegmentInfo");
                            nib.a.obj(seg, "UISegmentInfo", img);
                        }
                        nib.a.int(seg, "UISegmentStyle", 5);
                        segs.push(seg);
                    }
                }
                let arr = nib.a.array("NSMutableArray", &segs);
                nib.a.obj(id, "UISegments", arr);
                nib.a.int(
                    id,
                    "UISelectedSegmentIndex",
                    e.attr("selectedSegmentIndex")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(-1),
                );
                if let Some(c) = self.keyed_color(nib, e, "selectedSegmentTintColor")? {
                    nib.a.obj(id, "UISelectedSegmentTintColor", c);
                }
            }
            "UITextField" => {
                self.control(nib, id, e);
                let font = self.font(nib, e.keyed("fontDescription", "fontDescription"), 14.0)?;
                nib.a.obj(id, "UIFont", font);
                if let Some(p) = e.attr("placeholder") {
                    let s = self.text(nib, p, e, "placeholder");
                    nib.a.obj(id, "UIPlaceholder", s);
                }
                nib.a.int(
                    id,
                    "UITextAlignment",
                    text_alignment(e.attr("textAlignment")),
                );
                if let Some(t) = e.attr("text") {
                    let s = self.text(nib, t, e, "text");
                    nib.a.obj(id, "UIText", s);
                }
                let color = match self.keyed_color(nib, e, "textColor")? {
                    Some(c) => c,
                    None => self.system_label_color(nib),
                };
                nib.a.obj(id, "UITextColor", color);
                let border = match e.attr("borderStyle") {
                    Some("line") => 1,
                    Some("bezel") => 2,
                    Some("roundedRect") => 3,
                    _ => 0,
                };
                if border != 0 {
                    nib.a.int(id, "UIBorderStyle", border);
                }
                if let Some(v) = f(e, "minimumFontSize") {
                    nib.a.boolean(id, "UIAdjustsFontSizeToFit", true);
                    nib.a.f32(id, "UIMinimumFontSize", v);
                }
                nib.a.doubles(id, "UIClearButtonOffset", &[3.0, 1.0]);
                if let Some(cb) = e.attr("clearButtonMode") {
                    let v = match cb {
                        "whileEditing" => 1,
                        "unlessEditing" => 2,
                        "always" => 3,
                        _ => 0,
                    };
                    nib.a.int(id, "UIClearButtonMode", v);
                }
                self.text_traits(nib, id, e);
            }
            "UIActivityIndicatorView" => {
                let large = matches!(e.attr("style"), Some("large") | Some("whiteLarge"));
                nib.a.int(
                    id,
                    "UIActivityIndicatorViewStyle-Modern",
                    if large { 101 } else { 100 },
                );
                nib.a.int(
                    id,
                    "UIActivityIndicatorViewStyle",
                    if large { 0 } else { 1 },
                );
                nib.a
                    .boolean(id, "UIHidesWhenStopped", !no(e, "hidesWhenStopped"));
                nib.a.boolean(id, "UIAnimating", yes(e, "animating"));
                match self.keyed_color(nib, e, "color")? {
                    Some(c) => nib.a.obj(id, "UIColor", c),
                    None => nib.a.nil(id, "UIColor"),
                }
            }
            "UIProgressView" => {
                nib.a.f32(id, "UIProgress", f(e, "progress").unwrap_or(0.0));
                if e.attr("progressViewStyle") == Some("bar") {
                    nib.a.int(id, "UIProgressViewStyle", 1);
                }
                if let Some(c) = self.keyed_color(nib, e, "progressTintColor")? {
                    nib.a.obj(id, "UIProgressTintColor", c);
                }
                if let Some(c) = self.keyed_color(nib, e, "trackTintColor")? {
                    nib.a.obj(id, "UITrackTintColor", c);
                }
            }
            "UIPageControl" => {
                nib.a.int(
                    id,
                    "UINumberOfPages",
                    e.attr("numberOfPages")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(3),
                );
                nib.a.int(
                    id,
                    "UICurrentPage",
                    e.attr("currentPage")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0),
                );
                if let Some(c) = self.keyed_color(nib, e, "currentPageIndicatorTintColor")? {
                    nib.a.obj(id, "UICurrentPageIndicatorTintColor", c);
                }
                if let Some(c) = self.keyed_color(nib, e, "pageIndicatorTintColor")? {
                    nib.a.obj(id, "UIPageIndicatorTintColor", c);
                }
            }
            "UIToolbar" | "UITabBar" | "UINavigationBar" => {
                if let Some(items) = e.child("items") {
                    let mut ids = Vec::new();
                    for it in &items.children {
                        ids.push(match it.name.as_str() {
                            "barButtonItem" => self.bar_button(nib, it)?,
                            "tabBarItem" => self.tab_bar_item(nib, it)?,
                            "navigationItem" => self.navigation_item(nib, it, None)?,
                            other => return Err(format!("unsupported bar item <{other}>")),
                        });
                    }
                    let arr = nib.a.array("NSArray", &ids);
                    nib.a.obj(id, "UIItems", arr);
                }
                if base == "UINavigationBar" && yes(e, "largeTitles") {
                    nib.a.boolean(id, "UIBarPrefersLargeTitles", true);
                }
                nib.a
                    .int(id, "UIBarPosition", if base == "UIToolbar" { 1 } else { 2 });
                nib.a.int(
                    id,
                    "UIBarTranslucence",
                    if no(e, "translucent") { 2 } else { 1 },
                );
                if let Some(c) = self.keyed_color(nib, e, "barTintColor")? {
                    nib.a.obj(id, "UIBarTintColor", c);
                }
            }
            "UISearchBar" => {
                if let Some(p) = e.attr("placeholder") {
                    let s = self.text(nib, p, e, "placeholder");
                    nib.a.obj(id, "UIPlaceholder", s);
                }
            }
            "UIView" | "UIControl" => {
                if e.name == "control" {
                    self.control(nib, id, e);
                }
            }
            "UIVisualEffectView" | "MKMapView" | "WKWebView" | "UIDatePicker" | "UIPickerView" => {
                // Created with their defaults; IB-specific configuration is not encoded.
            }
            _ => {}
        }
        Ok(())
    }

    fn control(&self, nib: &mut Nib, id: Id, e: &Element) {
        if let Some(h) = e.attr("contentHorizontalAlignment") {
            let v = match h {
                "left" => 1,
                "right" => 2,
                "fill" => 3,
                "leading" => 4,
                "trailing" => 5,
                _ => 0,
            };
            if v != 0 {
                nib.a.int(id, "UIContentHorizontalAlignment", v);
            }
        }
        if let Some(vv) = e.attr("contentVerticalAlignment") {
            let v = match vv {
                "top" => 1,
                "bottom" => 2,
                "fill" => 3,
                _ => 0,
            };
            if v != 0 {
                nib.a.int(id, "UIContentVerticalAlignment", v);
            }
        }
        if no(e, "enabled") {
            nib.a.boolean(id, "UIDisabled", true);
        }
        if yes(e, "selected") {
            nib.a.boolean(id, "UISelected", true);
        }
    }

    fn text_traits(&self, nib: &mut Nib, id: Id, e: &Element) {
        let Some(t) = e.child("textInputTraits") else {
            return;
        };
        let map = |v: Option<&str>, table: &[(&str, i64)]| {
            v.and_then(|v| table.iter().find(|(n, _)| *n == v).map(|(_, x)| *x))
        };
        if let Some(v) = map(
            t.attr("autocapitalizationType"),
            &[
                ("none", 0),
                ("words", 1),
                ("sentences", 2),
                ("allCharacters", 3),
            ],
        ) {
            nib.a.int(id, "UIAutocapitalizationType", v);
        }
        if let Some(v) = map(
            t.attr("autocorrectionType"),
            &[("default", 0), ("no", 1), ("yes", 2)],
        ) {
            nib.a.int(id, "UIAutocorrectionType", v);
        }
        if let Some(v) = map(
            t.attr("keyboardType"),
            &[
                ("default", 0),
                ("alphabet", 1),
                ("numbersAndPunctuation", 2),
                ("URL", 3),
                ("numberPad", 4),
                ("phonePad", 5),
                ("namePhonePad", 6),
                ("emailAddress", 7),
                ("decimalPad", 8),
                ("twitter", 9),
                ("webSearch", 10),
                ("asciiCapableNumberPad", 11),
            ],
        ) {
            nib.a.int(id, "UIKeyboardType", v);
        }
        if let Some(v) = map(
            t.attr("returnKeyType"),
            &[
                ("default", 0),
                ("go", 1),
                ("google", 2),
                ("join", 3),
                ("next", 4),
                ("route", 5),
                ("search", 6),
                ("send", 7),
                ("yahoo", 8),
                ("done", 9),
                ("emergencyCall", 10),
                ("continue", 11),
            ],
        ) {
            nib.a.int(id, "UIReturnKeyType", v);
        }
        if yes(t, "secureTextEntry") {
            nib.a.boolean(id, "UISecureTextEntry", true);
        }
        if let Some(ct) = t.attr("textContentType") {
            nib.a.str_key(id, "UITextContentType", ct);
        }
    }

    fn scroll(&self, nib: &mut Nib, id: Id, e: &Element) {
        nib.a
            .int(id, "UIScrollViewIndicatorInsetAdjustmentBehavior", 1);
        if no(e, "showsHorizontalScrollIndicator") {
            nib.a.boolean(id, "UIShowsHorizontalScrollIndicator", false);
        }
        if no(e, "showsVerticalScrollIndicator") {
            nib.a.boolean(id, "UIShowsVerticalScrollIndicator", false);
        }
        if yes(e, "pagingEnabled") {
            nib.a.boolean(id, "UIPagingEnabled", true);
        }
        if no(e, "bounces") {
            nib.a.boolean(id, "UIBounceEnabled", false);
        }
        if no(e, "scrollEnabled") {
            nib.a.boolean(id, "UIScrollDisabled", true);
        }
        nib.a.boolean(id, "UIBouncesZoom", true);
        if yes(e, "alwaysBounceVertical") {
            nib.a.boolean(id, "UIAlwaysBounceVertical", true);
        }
        if yes(e, "alwaysBounceHorizontal") {
            nib.a.boolean(id, "UIAlwaysBounceHorizontal", true);
        }
        let behavior = match e.attr("contentInsetAdjustmentBehavior") {
            Some("scrollableAxes") => 1,
            Some("never") => 2,
            Some("always") => 3,
            _ => 0,
        };
        nib.a
            .int(id, "UIScrollViewContentInsetAdjustmentBehavior", behavior);
        if e.attr("keyboardDismissMode") == Some("onDrag") {
            nib.a.int(id, "UIKeyboardDismissMode", 1);
        } else if e.attr("keyboardDismissMode") == Some("interactive") {
            nib.a.int(id, "UIKeyboardDismissMode", 2);
        }
    }

    fn table(&self, nib: &mut Nib, id: Id, e: &Element) -> R<()> {
        let style = match e.attr("style") {
            Some("grouped") => 1,
            Some("insetGrouped") => 2,
            _ => 0,
        };
        nib.a.int(id, "UITableViewStyle", style);
        nib.a.int(id, "UIStyle", 1);
        let sep = match e.attr("separatorStyle") {
            Some("none") => 0,
            Some("singleLineEtched") => 2,
            _ => 1,
        };
        nib.a.int(id, "UISeparatorStyle", sep);
        nib.a.int(id, "UISeparatorStyleIOS5AndLater", sep);
        nib.a.boolean(id, "UIPrefetchingEnabled", true);
        nib.a
            .f32(id, "UIRowHeight", f(e, "rowHeight").unwrap_or(-1.0));
        nib.a.f32(
            id,
            "UISectionHeaderHeight",
            f(e, "sectionHeaderHeight").unwrap_or(-1.0),
        );
        nib.a.f32(
            id,
            "UISectionFooterHeight",
            f(e, "sectionFooterHeight").unwrap_or(-1.0),
        );
        nib.a.f32(
            id,
            "UIEstimatedRowHeight",
            f(e, "estimatedRowHeight").unwrap_or(-1.0),
        );
        nib.a.f32(
            id,
            "UIEstimatedSectionHeaderHeight",
            f(e, "estimatedSectionHeaderHeight").unwrap_or(0.0),
        );
        nib.a.f32(
            id,
            "UIEstimatedSectionFooterHeight",
            f(e, "estimatedSectionFooterHeight").unwrap_or(0.0),
        );
        nib.a.f64(id, "UIFillerRowHeight", 0.0);
        nib.a.f64(id, "UISectionHeaderTopPadding", -1.0);
        nib.a.boolean(id, "UIInsetsContentViewsToSafeArea", true);
        if e.attr("dataMode") == Some("static") {
            self.static_sections(nib, e)?;
        }
        let cells: Vec<&Element> = e
            .child("prototypes")
            .map(|p| p.children_named("tableViewCell").collect())
            .unwrap_or_default();
        self.prototypes(
            nib,
            id,
            &cells,
            "UITableViewCellPrototypeNibs",
            "UITableViewCellPrototypeNibExternalObjects",
        )?;
        nib.a.int(id, "UISeparatorInsetReference", 0);
        Ok(())
    }

    /// Static cells, as ibtool archives them: a top-level `UITableViewDataSource`
    /// holding sections of rows, each row its cell (archived in this nib), and the
    /// controller's `staticDataSource` outlet pointing at it.
    fn static_sections(&self, nib: &mut Nib, table: &Element) -> R<()> {
        let mut sections = Vec::new();
        for sec in table
            .child("sections")
            .into_iter()
            .flat_map(|s| s.children_named("tableViewSection"))
        {
            let sid = nib.a.add("UITableViewSection");
            for (attr, key) in [
                ("headerTitle", "UITableSectionHeaderTitle"),
                ("footerTitle", "UITableSectionFooterTitle"),
            ] {
                if let Some(t) = sec.attr(attr) {
                    nib.a.str_key(sid, key, t);
                }
            }
            let mut rows = Vec::new();
            for cell in sec
                .child("cells")
                .into_iter()
                .flat_map(|c| c.children_named("tableViewCell"))
            {
                let row = nib.a.add("UITableViewRow");
                let cid = self.view(nib, cell)?;
                nib.a.obj(row, "UITableRowCell", cid);
                nib.a.f32(
                    row,
                    "UITableRowHeight",
                    f(cell, "rowHeight").unwrap_or(-1.0),
                );
                rows.push(row);
            }
            let arr = nib.a.array("NSArray", &rows);
            nib.a.obj(sid, "UITableSectionRows", arr);
            sections.push(sid);
        }
        let ds = nib.a.add("UITableViewDataSource");
        let arr = nib.a.array("NSArray", &sections);
        nib.a.obj(ds, "UITableSections", arr);
        nib.late_top.push(ds);
        nib.all.push(ds);
        nib.outlet("staticDataSource", nib.files_owner, ds);
        Ok(())
    }

    fn collection(&self, nib: &mut Nib, id: Id, e: &Element) -> R<()> {
        nib.a.nil(id, "UIDelegate");
        if let Some(l) = e
            .children
            .iter()
            .find(|c| c.name == "collectionViewFlowLayout")
        {
            let lid = match l
                .attr("id")
                .and_then(|i| nib.local.get(&Ref::Obj(i.to_string())).copied())
            {
                Some(x) => x,
                None => nib.a.add("UICollectionViewFlowLayout"),
            };
            nib.all.push(lid);
            if let Some(s) = l
                .children
                .iter()
                .find(|c| c.name == "size" && c.attr("key") == Some("itemSize"))
            {
                nib.a.doubles(
                    lid,
                    "UIItemSize",
                    &[
                        f(s, "width").unwrap_or(50.0),
                        f(s, "height").unwrap_or(50.0),
                    ],
                );
            }
            if let Some(v) = f(l, "minimumLineSpacing")
                && v != 10.0
            {
                nib.a.f64(lid, "UILineSpacing", v);
            }
            if let Some(v) = f(l, "minimumInteritemSpacing")
                && v != 10.0
            {
                nib.a.f64(lid, "UIInteritemSpacing", v);
            }
            if l.attr("scrollDirection") == Some("horizontal") {
                nib.a.int(lid, "UIScrollDirection", 1);
            }
            if let Some(s) = l
                .children
                .iter()
                .find(|c| c.name == "inset" && c.attr("key") == Some("sectionInset"))
            {
                let v = [
                    f(s, "minY").unwrap_or(0.0),
                    f(s, "minX").unwrap_or(0.0),
                    f(s, "maxY").unwrap_or(0.0),
                    f(s, "maxX").unwrap_or(0.0),
                ];
                if v.iter().any(|x| *x != 0.0) {
                    nib.a.doubles(lid, "UISectionInset", &v);
                }
            }
            if (l.attr("estimatedItemSize").is_some()
                || l.children
                    .iter()
                    .any(|c| c.attr("key") == Some("estimatedItemSize")))
                && let Some(s) = l
                    .children
                    .iter()
                    .find(|c| c.attr("key") == Some("estimatedItemSize"))
            {
                nib.a.doubles(
                    lid,
                    "UIEstimatedItemSize",
                    &[f(s, "width").unwrap_or(0.0), f(s, "height").unwrap_or(0.0)],
                );
            }
            nib.a.obj(id, "UICollectionLayout", lid);
        } else if e.children.iter().any(|c| c.name == "collectionViewLayout") {
            return Err(
                "custom collection view layouts in storyboards are not supported yet".into(),
            );
        }
        nib.a
            .boolean(id, "UIAllowsUserInitiatedMultipleSelection", true);
        let cells: Vec<&Element> = e
            .child("cells")
            .map(|p| {
                p.children
                    .iter()
                    .filter(|c| c.name == "collectionViewCell")
                    .collect()
            })
            .unwrap_or_default();
        self.prototypes(
            nib,
            id,
            &cells,
            "UICollectionViewCellNibDict",
            "UICollectionViewCellPrototypeNibExternalObjects",
        )?;
        let supplementary: Vec<_> = e.children_named("collectionReusableView").collect();
        self.prototypes(
            nib,
            id,
            &supplementary,
            "UICollectionViewSupplementaryViewNibDict",
            "UICollectionViewSupplementaryViewPrototypeNibExternalObjects",
        )?;
        nib.a
            .boolean(id, "UICollectionViewPrefetchingEnabled", true);
        Ok(())
    }

    /// Prototype cells become nested nibs; references from a cell to objects
    /// outside it go through the cell nib's upstream placeholders, resolved
    /// in the enclosing nib.
    fn prototypes(
        &self,
        nib: &mut Nib,
        owner: Id,
        cells: &[&Element],
        nibs_key: &str,
        externals_key: &str,
    ) -> R<()> {
        if cells.is_empty() {
            return Ok(());
        }
        let mut nib_pairs = Vec::new();
        let mut ext_pairs = Vec::new();
        for cell in cells {
            let reuse = cell.attr("reuseIdentifier").unwrap_or("");
            let registration = match (cell.name.as_str(), cell.attr("key")) {
                ("collectionReusableView", Some("sectionHeaderView")) => {
                    format!("UICollectionElementKindSectionHeader/{reuse}")
                }
                ("collectionReusableView", Some("sectionFooterView")) => {
                    format!("UICollectionElementKindSectionFooter/{reuse}")
                }
                ("collectionReusableView", kind) => {
                    return Err(format!(
                        "unsupported collection supplementary view kind {kind:?}"
                    ));
                }
                _ => reuse.to_string(),
            };
            let mut child = Nib::new(None);
            let mut els = Vec::new();
            collect_ids(cell, &mut els, true, true);
            for el in &els {
                self.alloc(&mut child, el);
            }
            let cid = self.view(&mut child, cell)?;
            child.top.push(cid);
            self.connections_for(&mut child, &els)?;
            // Cell-triggered segues.
            for s in cell
                .child("connections")
                .into_iter()
                .flat_map(|c| c.children_named("segue"))
            {
                if let Some(sid) = s.attr("id") {
                    let t = child.resolve(&Ref::Segue(sid.to_string()));
                    child.outlet("selectionSegueTemplate", cid, t);
                }
            }
            let ups = child.upstream.clone();
            let bytes = child.finish();
            let k = nib.a.string(&registration);
            let uinib = nib.a.add("UINib");
            nib.a
                .boolean(uinib, "captureEnclosingNIBBundleOnDecode", true);
            let data = nib.a.add("NSData");
            nib.a.set(data, "NS.bytes", Val::Data(bytes));
            nib.a.obj(uinib, "archiveData", data);
            nib_pairs.push((k, uinib));
            let mut pairs = Vec::new();
            for (name, r) in ups {
                let nk = nib.a.string(&name);
                let target = nib.resolve(&r);
                pairs.push((nk, target));
            }
            let d = nib.a.dict("NSMutableDictionary", &pairs);
            ext_pairs.push((k, d));
        }
        let nd = nib.a.dict("NSMutableDictionary", &nib_pairs);
        let ed = nib.a.dict("NSMutableDictionary", &ext_pairs);
        if nibs_key.starts_with("UITableView") {
            nib.a.obj(owner, nibs_key, nd);
            nib.a.obj(owner, externals_key, ed);
        } else {
            nib.a.obj(owner, externals_key, ed);
            nib.a.obj(owner, nibs_key, nd);
        }
        Ok(())
    }

    fn button(&self, nib: &mut Nib, id: Id, e: &Element) -> R<()> {
        self.control(nib, id, e);
        let config = e.keyed("buttonConfiguration", "configuration");
        if config.is_none() {
            let mut pairs = Vec::new();
            for st in e.children_named("state") {
                let state = match st.attr("key") {
                    Some("highlighted") => 1,
                    Some("disabled") => 2,
                    Some("selected") => 4,
                    _ => 0,
                };
                let content = nib.a.add("UIButtonContent");
                if let Some(t) = st.attr("title") {
                    let prop = format!("{}Title", st.attr("key").unwrap_or("normal"));
                    let s = self.text(nib, t, e, &prop);
                    nib.a.obj(content, "UITitle", s);
                }
                if let Some(img) = self.image_attr(nib, st, "image") {
                    nib.a.obj(content, "UIImage", img);
                }
                if let Some(img) = self.image_attr(nib, st, "backgroundImage") {
                    nib.a.obj(content, "UIBackgroundImage", img);
                }
                if let Some(c) = self.keyed_color(nib, st, "titleColor")? {
                    nib.a.obj(content, "UITitleColor", c);
                }
                if let Some(c) = self.keyed_color(nib, st, "titleShadowColor")? {
                    nib.a.obj(content, "UIShadowColor", c);
                }
                let k = nib.a.number_int(state);
                pairs.push((k, content));
            }
            if !pairs.is_empty() {
                let d = nib.a.dict("NSMutableDictionary", &pairs);
                nib.a.obj(id, "UIButtonStatefulContent", d);
            }
        }
        nib.a.boolean(id, "UIAdjustsImageWhenHighlighted", true);
        nib.a.boolean(id, "UIAdjustsImageWhenDisabled", true);
        let btype = match e.attr("buttonType") {
            Some("custom") | None => 0,
            Some("system") | Some("roundedRect") => 1,
            Some("detailDisclosure") => 2,
            Some("infoLight") => 3,
            Some("infoDark") => 4,
            Some("contactAdd") => 5,
            Some("close") => 7,
            Some(_) => 1,
        };
        nib.a.int(id, "UIButtonType", btype);
        match config {
            None => {
                let font = self.font(nib, e.keyed("fontDescription", "fontDescription"), 15.0)?;
                nib.a.obj(id, "UIFont", font);
                nib.a.nil(id, "UIButtonConfiguration");
            }
            Some(c) => {
                let cfg = self.button_configuration(nib, e, c)?;
                nib.a.obj(id, "UIButtonConfiguration", cfg);
            }
        }
        Ok(())
    }

    fn button_configuration(&self, nib: &mut Nib, button: &Element, c: &Element) -> R<Id> {
        let style = match c.attr("style") {
            Some("plain") | None => 0,
            Some("gray") => 1,
            Some("tinted") => 2,
            Some("filled") => 3,
            Some("borderless") => 4,
            Some("bordered") => 5,
            Some("borderedTinted") => 6,
            Some("borderedProminent") => 7,
            Some(other) => {
                return Err(format!(
                    "button configuration style {other} is not supported yet"
                ));
            }
        };
        let a = &mut nib.a;
        let id = a.add("UIButtonConfiguration");
        a.int(id, "UIButtonConfigurationButtonStyle", style);
        let bg = a.add("UIBackgroundConfiguration");
        let clear = colors::system_white(a, "clearColor", 0.0, 0.0);
        let insets = a.string("{0, 0, 0, 0}");
        for (k, v) in [
            ("customView", Val::Nil),
            ("hasCustomized-customView", Val::Bool(false)),
            ("cornerRadius", Val::F64(17.0)),
            ("hasCustomized-cornerRadius", Val::Bool(false)),
            ("maskedCorners", Val::Int(15)),
            ("hasCustomized-maskedCorners", Val::Bool(false)),
            ("backgroundColor", Val::Obj(clear)),
            ("hasCustomized-backgroundColor", Val::Bool(false)),
            ("backgroundColorTransformerIdentifier", Val::Int(0)),
            (
                "hasCustomized-backgroundColorTransformerIdentifier",
                Val::Bool(false),
            ),
            ("visualEffect", Val::Nil),
            ("hasCustomized-visualEffect", Val::Bool(false)),
            ("visualEffectGroupName", Val::Nil),
            ("hasCustomized-visualEffectGroupName", Val::Bool(false)),
            ("visualEffectblurClippingMode", Val::Int(0)),
            ("image", Val::Nil),
            ("hasCustomized-image", Val::Bool(false)),
            ("imageContentMode", Val::Int(0)),
            ("hasCustomized-imageContentMode", Val::Bool(false)),
            ("backgroundInsets", Val::Obj(insets)),
            ("hasCustomized-backgroundInsets", Val::Bool(false)),
            ("edgesAddingLayoutMarginsToBackgroundInsets", Val::Int(0)),
            (
                "hasCustomized-edgesAddingLayoutMarginsToBackgroundInsets",
                Val::Bool(false),
            ),
            ("strokeColor", Val::Obj(clear)),
            ("hasCustomized-strokeColor", Val::Bool(true)),
            ("strokeColorTransformerIdentifier", Val::Int(0)),
            (
                "hasCustomized-strokeColorTransformerIdentifier",
                Val::Bool(false),
            ),
            ("strokeWidth", Val::F64(1.0)),
            ("hasCustomized-strokeWidth", Val::Bool(true)),
            ("strokeOutset", Val::F64(0.0)),
            ("hasCustomized-strokeOutset", Val::Bool(false)),
            ("strokeLocation", Val::Int(0)),
            ("defaultStyle", Val::Int(0)),
            ("defaultStyle_v2", Val::Int(0)),
        ] {
            a.set(bg, k, v);
        }
        a.obj(id, "UIButtonConfigurationBackground", bg);
        let corner = match c.attr("cornerStyle") {
            Some("fixed") => -1,
            Some("small") => 1,
            Some("medium") => 2,
            Some("large") => 3,
            Some("capsule") => 4,
            _ => 0,
        };
        a.int(id, "UIButtonConfigurationCornerStyle", corner);
        let size = match c.attr("buttonSize") {
            Some("mini") => 3,
            Some("small") => 2,
            Some("large") => 1,
            _ => 0,
        };
        a.int(id, "UIButtonConfigurationButtonSize", size);
        a.int(id, "UIButtonConfigurationMacIdiomStyle", 0);
        match self.keyed_color(nib, c, "baseBackgroundColor")? {
            Some(col) => nib
                .a
                .obj(id, "UIButtonConfigurationBaseBackgroundColor", col),
            None => nib.a.nil(id, "UIButtonConfigurationBaseBackgroundColor"),
        }
        match self.keyed_color(nib, c, "baseForegroundColor")? {
            Some(col) => nib
                .a
                .obj(id, "UIButtonConfigurationBaseForegroundColor", col),
            None => nib.a.nil(id, "UIButtonConfigurationBaseForegroundColor"),
        }
        match self.image_attr(nib, c, "image") {
            Some(img) => nib.a.obj(id, "UIButtonConfigurationImage", img),
            None => nib.a.nil(id, "UIButtonConfigurationImage"),
        }
        nib.a.nil(
            id,
            "UIButtonConfigurationPreferredSymbolConfigurationForImage",
        );
        nib.a
            .nil(id, "UIButtonConfigurationSymbolContentTransition");
        nib.a.boolean(
            id,
            "UIButtonConfigurationShowsActivityIndicator",
            yes(c, "showsActivityIndicator"),
        );
        let title = c.attr("title").unwrap_or("");
        let ts = self.text(nib, title, button, "configuration.title");
        let attrs = nib.a.dict("NSDictionary", &[]);
        let at = nib.a.add("NSAttributedString");
        nib.a.obj(at, "NSString", ts);
        nib.a.obj(at, "NSAttributes", attrs);
        nib.a.obj(id, "UIButtonConfigurationTitle", at);
        let sub = c.attr("subtitle").unwrap_or("");
        let ss = if sub.is_empty() {
            nib.a.string("")
        } else {
            self.text(nib, sub, button, "configuration.subtitle")
        };
        let st = nib.a.add("NSAttributedString");
        nib.a.obj(st, "NSString", ss);
        nib.a.obj(id, "UIButtonConfigurationSubtitle", st);
        let placement = match c.attr("imagePlacement") {
            Some("trailing") => 8,
            Some("top") => 1,
            Some("bottom") => 4,
            _ => 2,
        };
        nib.a
            .int(id, "UIButtonConfigurationImagePlacement", placement);
        nib.a.f32(
            id,
            "UIButtonConfigurationImagePadding",
            f(c, "imagePadding").unwrap_or(0.0),
        );
        nib.a.f32(
            id,
            "UIButtonConfigurationTitlePadding",
            f(c, "titlePadding").unwrap_or(1.0),
        );
        nib.a.int(id, "UIButtonConfigurationTitleAlignment", 0);
        Ok(id)
    }

    fn constraint(&self, nib: &mut Nib, c: &Element, owner: &Element) -> R<Id> {
        let id = match c
            .attr("id")
            .and_then(|i| nib.local.get(&Ref::Obj(i.to_string())).copied())
        {
            Some(x) => x,
            None => nib.a.add("NSLayoutConstraint"),
        };
        nib.all.push(id);
        let owner_id = owner.attr("id").unwrap_or("");
        let first = c.attr("firstItem").unwrap_or(owner_id);
        let fa = attribute(c.attr("firstAttribute").unwrap_or("")).ok_or_else(|| {
            format!(
                "constraint {}: unknown attribute {:?}",
                c.attr("id").unwrap_or("?"),
                c.attr("firstAttribute")
            )
        })?;
        let fid = self.item(nib, first)?;
        nib.a.obj(id, "NSFirstItem", fid);
        nib.a.int(id, "NSFirstAttributeV2", fa);
        nib.a.int(id, "NSFirstAttribute", fa);
        match c.attr("relation") {
            Some("greaterThanOrEqual") => nib.a.int(id, "NSRelation", 1),
            Some("lessThanOrEqual") => nib.a.int(id, "NSRelation", -1),
            _ => {}
        }
        if let Some(m) = c.attr("multiplier") {
            let v = match m.split_once(':') {
                Some((a, b)) => a.parse::<f64>().unwrap_or(1.0) / b.parse::<f64>().unwrap_or(1.0),
                None => m.parse().unwrap_or(1.0),
            };
            if v != 1.0 {
                nib.a.f64(id, "NSMultiplier", v);
            }
        }
        if let Some(sa) = c.attr("secondAttribute") {
            let second = c.attr("secondItem").unwrap_or(owner_id);
            let sa = attribute(sa).ok_or_else(|| format!("constraint: unknown attribute {sa}"))?;
            let sid = self.item(nib, second)?;
            nib.a.obj(id, "NSSecondItem", sid);
            nib.a.int(id, "NSSecondAttributeV2", sa);
            nib.a.int(id, "NSSecondAttribute", sa);
        }
        let constant = f(c, "constant").unwrap_or(0.0);
        if constant != 0.0 {
            nib.a.f64(id, "NSConstantV2", constant);
        }
        nib.a.boolean(id, "NSShouldBeArchived", true);
        if let Some(p) = c.attr("priority").and_then(|v| v.parse::<f64>().ok())
            && p != 1000.0
        {
            nib.a.int(id, "NSPriority", p as i64);
        }
        if let Some(ident) = c.attr("identifier") {
            nib.a.str_key(id, "NSLayoutIdentifier", ident);
        }
        if constant != 0.0 {
            nib.a.f64(id, "NSConstant", constant);
        }
        if yes(c, "placeholder") {
            // Placeholder constraints are removed at build time by ibtool.
            nib.a.objects[id].0 = "NSLayoutConstraint".into();
        }
        Ok(id)
    }

    /// A constraint item: a view, or a layout guide (encoded on first use).
    fn item(&self, nib: &mut Nib, ib: &str) -> R<Id> {
        let e = self.by_id.get(ib).copied();
        if let Some(g) = e.filter(|g| g.name == "viewLayoutGuide") {
            let gid = nib.resolve(&Ref::Obj(ib.to_string()));
            if !nib.a.has(gid, "UILayoutGuideIdentifier") && nib.a.class_of(gid) == "UILayoutGuide"
            {
                let owner_ib = self.parent_of.get(ib).cloned().unwrap_or_default();
                let owner = nib.resolve(&Ref::Obj(owner_ib.clone()));
                // Identifiers, flags and system constraints as ibtool writes
                // them (Xcode 27.2): the safe area guide is archived, the
                // keyboard and scroll view guides are recreated by UIKit.
                let (ident, archived, sys): (&str, bool, &[(bool, i64, &str)]) = match g.attr("key")
                {
                    Some("safeArea") => (
                        "UIViewSafeAreaLayoutGuide",
                        true,
                        &[
                            (true, 3, "top"),
                            (true, 1, "left"),
                            (false, 4, "bottom"),
                            (false, 2, "right"),
                        ],
                    ),
                    Some("keyboard") => ("UIViewKeyboardLayoutGuide", false, &[]),
                    Some("contentLayoutGuide") => {
                        nib.a.set_class(gid, "_UIScrollViewLayoutGuide");
                        (
                            "UIScrollView-contentLayoutGuide",
                            false,
                            &[(true, 1, "minX"), (true, 3, "minY")],
                        )
                    }
                    Some("frameLayoutGuide") => (
                        "UIScrollView-frameLayoutGuide",
                        false,
                        &[
                            (true, 1, "minX"),
                            (true, 3, "minY"),
                            (true, 7, "width"),
                            (true, 8, "height"),
                        ],
                    ),
                    Some(other) => return Err(format!("layout guide {other} is not supported")),
                    None => return Err("layout guide without a key".into()),
                };
                nib.a.obj(gid, "UILayoutGuideOwningView", owner);
                nib.a.str_key(gid, "UILayoutGuideIdentifier", ident);
                nib.a.boolean(gid, "UILayoutGuideOwningViewIsLocked", true);
                nib.a
                    .boolean(gid, "UILayoutGuideShouldBeArchived", archived);
                nib.a
                    .boolean(gid, "UILayoutGuideAllowsNegativeDimensions", archived);
                if sys.is_empty() {
                    nib.a.nil(gid, "UILayoutGuideSystemConstraints");
                } else {
                    let mut ids = Vec::new();
                    for (first_is_guide, attr, name) in sys {
                        let c = nib.a.add("NSLayoutConstraint");
                        let (a1, a2) = if *first_is_guide {
                            (gid, owner)
                        } else {
                            (owner, gid)
                        };
                        nib.a.obj(c, "NSFirstItem", a1);
                        nib.a.int(c, "NSFirstAttributeV2", *attr);
                        nib.a.int(c, "NSFirstAttribute", *attr);
                        nib.a.obj(c, "NSSecondItem", a2);
                        nib.a.int(c, "NSSecondAttributeV2", *attr);
                        nib.a.int(c, "NSSecondAttribute", *attr);
                        nib.a.boolean(c, "NSShouldBeArchived", false);
                        nib.a
                            .str_key(c, "NSLayoutIdentifier", &format!("{ident}-{name}"));
                        ids.push(c);
                    }
                    let arr = nib.a.array("NSArray", &ids);
                    nib.a.obj(gid, "UILayoutGuideSystemConstraints", arr);
                }
            }
            return Ok(gid);
        }
        Ok(nib.resolve(&Ref::Obj(ib.to_string())))
    }

    fn runtime_attributes(&self, nib: &mut Nib, id: Id, e: &Element) -> R<()> {
        let Some(list) = e.child("userDefinedRuntimeAttributes") else {
            return Ok(());
        };
        for at in list.children_named("userDefinedRuntimeAttribute") {
            let key = at.attr("keyPath").unwrap_or("");
            let value_el = at.children.iter().find(|c| c.attr("key") == Some("value"));
            let v = match at.attr("type").unwrap_or("") {
                "boolean" => nib.a.number_bool(yes(at, "value")),
                "number" => match value_el {
                    Some(n) if n.name == "integer" => {
                        nib.a.number_int(f(n, "value").unwrap_or(0.0) as i64)
                    }
                    Some(n) => nib.a.number_f64(f(n, "value").unwrap_or(0.0)),
                    None => nib.a.number_f64(f(at, "value").unwrap_or(0.0)),
                },
                "string" => nib.a.string(at.attr("value").unwrap_or("")),
                "localizedString" => self.text(nib, at.attr("value").unwrap_or(""), e, key),
                "color" => match value_el {
                    Some(c) => self.color(nib, c)?,
                    None => continue,
                },
                "image" => match at.attr("value") {
                    Some(n) => self.image(nib, n, false),
                    None => continue,
                },
                "point" | "size" | "rect" | "range" => {
                    let el = value_el.ok_or("runtime attribute without value")?;
                    let (special, key2, text) = match at.attr("type").unwrap() {
                        "point" => (
                            1,
                            "NS.pointval",
                            format!("{{{}, {}}}", num(f(el, "x")), num(f(el, "y"))),
                        ),
                        "size" => (
                            2,
                            "NS.sizeval",
                            format!("{{{}, {}}}", num(f(el, "width")), num(f(el, "height"))),
                        ),
                        "rect" => (
                            3,
                            "NS.rectval",
                            format!(
                                "{{{{{}, {}}}, {{{}, {}}}}}",
                                num(f(el, "x")),
                                num(f(el, "y")),
                                num(f(el, "width")),
                                num(f(el, "height"))
                            ),
                        ),
                        _ => (
                            4,
                            "NS.rangeval",
                            format!("{{{}, {}}}", num(f(el, "location")), num(f(el, "length"))),
                        ),
                    };
                    let nv = nib.a.add("NSValue");
                    nib.a.int(nv, "NS.special", special);
                    let s = nib.a.string(&text);
                    nib.a.obj(nv, key2, s);
                    nv
                }
                "nil" => {
                    let p = nib.a.add("UINibKeyValuePair");
                    nib.a.obj(p, "UIObject", id);
                    nib.a.nil(p, "UIValue");
                    nib.a.str_key(p, "UIKeyPath", key);
                    nib.kv.push(p);
                    continue;
                }
                other => return Err(format!("runtime attribute type {other} is not supported")),
            };
            let p = nib.a.add("UINibKeyValuePair");
            nib.a.obj(p, "UIObject", id);
            nib.a.obj(p, "UIValue", v);
            nib.a.str_key(p, "UIKeyPath", key);
            nib.kv.push(p);
        }
        Ok(())
    }

    fn accessibility(&self, nib: &mut Nib, id: Id, e: &Element) {
        let Some(ac) = e.keyed("accessibility", "accessibilityConfiguration") else {
            return;
        };
        let c = nib.a.add("UIRuntimeAccessibilityConfiguration");
        nib.a.obj(c, "UIAccessibileObject", id);
        if let Some(v) = ac.attr("identifier") {
            nib.a.str_key(c, "UIAccessibilityIdentifier", v);
        }
        if let Some(v) = ac.attr("label") {
            nib.a.str_key(c, "UIAccessibilityLabel", v);
        }
        if let Some(v) = ac.attr("hint") {
            nib.a.str_key(c, "UIAccessibilityHint", v);
        }
        if let Some(v) = ac.attr("isElement") {
            let n = nib.a.number_bool(v == "YES");
            nib.a.obj(c, "UIAccessibilityElement", n);
        }
        nib.access.push(c);
    }

    fn bar_button(&self, nib: &mut Nib, e: &Element) -> R<Id> {
        let id = match e
            .attr("id")
            .and_then(|i| nib.local.get(&Ref::Obj(i.to_string())).copied())
        {
            Some(x) => x,
            None => self.alloc(nib, e),
        };
        nib.all.push(id);
        self.runtime_attributes(nib, id, e)?;
        nib.a.boolean(id, "UIEnabled", !no(e, "enabled"));
        if let Some(si) = e.attr("systemItem") {
            let v = match si {
                "done" => 0,
                "cancel" => 1,
                "edit" => 2,
                "save" => 3,
                "add" => 4,
                "flexibleSpace" => 5,
                "fixedSpace" => 6,
                "compose" => 7,
                "reply" => 8,
                "action" => 9,
                "organize" => 10,
                "bookmarks" => 11,
                "search" => 12,
                "refresh" => 13,
                "stop" => 14,
                "camera" => 15,
                "trash" => 16,
                "play" => 17,
                "pause" => 18,
                "rewind" => 19,
                "fastForward" => 20,
                "undo" => 21,
                "redo" => 22,
                "close" => 24,
                other => return Err(format!("bar button system item {other} is not supported")),
            };
            nib.a.boolean(id, "UIIsSystemItem", true);
            nib.a.int(id, "UISystemItem", v);
            if v == 5 || v == 6 {
                nib.a.boolean(id, "UIHidesSharedBG", true);
                if let Some(w) = f(e, "width") {
                    nib.a.f32(id, "UIWidth", w);
                }
                return Ok(id);
            }
        }
        let style = match e.attr("style") {
            Some("plain") => 0,
            Some("done") => 2,
            _ => 1,
        };
        nib.a.int(id, "UIStyle", style);
        if let Some(t) = e.attr("title") {
            let s = self.text(nib, t, e, "title");
            nib.a.obj(id, "UITitle", s);
        }
        if let Some(img) = self.image_attr(nib, e, "image") {
            nib.a.obj(id, "UIImage", img);
        }
        if let Some(c) = self.keyed_color(nib, e, "tintColor")? {
            nib.a.obj(id, "UITintColor", c);
        }
        self.finish_class(nib, id, e, "UIBarButtonItem");
        Ok(id)
    }

    fn tab_bar_item(&self, nib: &mut Nib, e: &Element) -> R<Id> {
        let id = match e
            .attr("id")
            .and_then(|i| nib.local.get(&Ref::Obj(i.to_string())).copied())
        {
            Some(x) => x,
            None => self.alloc(nib, e),
        };
        nib.all.push(id);
        nib.a.boolean(id, "UIEnabled", !no(e, "enabled"));
        if let Some(si) = e.attr("systemItem") {
            let v = match si {
                "more" => 0,
                "favorites" => 1,
                "featured" => 2,
                "topRated" => 3,
                "recents" => 4,
                "contacts" => 5,
                "history" => 6,
                "bookmarks" => 7,
                "search" => 8,
                "downloads" => 9,
                "mostRecent" => 10,
                "mostViewed" => 11,
                other => return Err(format!("tab bar system item {other} is not supported")),
            };
            nib.a.int(id, "UISystemItem", v);
        }
        if let Some(t) = e.attr("title") {
            let s = self.text(nib, t, e, "title");
            nib.a.obj(id, "UITitle", s);
        }
        if let Some(img) = self.image_attr(nib, e, "image") {
            nib.a.obj(id, "UIImage", img);
        }
        if let Some(img) = self.image_attr(nib, e, "selectedImage") {
            nib.a.obj(id, "UISelectedImage", img);
        }
        if let Some(b) = e.attr("badgeValue") {
            nib.a.str_key(id, "UIBadgeValue", b);
        }
        self.finish_class(nib, id, e, "UITabBarItem");
        Ok(id)
    }

    fn navigation_item(&self, nib: &mut Nib, e: &Element, bar: Option<Id>) -> R<Id> {
        let id = match e
            .attr("id")
            .and_then(|i| nib.local.get(&Ref::Obj(i.to_string())).copied())
        {
            Some(x) => x,
            None => self.alloc(nib, e),
        };
        nib.all.push(id);
        if let Some(t) = e.attr("title") {
            let s = self.text(nib, t, e, "title");
            nib.a.obj(id, "UITitle", s);
            let attrs = nib.a.dict("NSDictionary", &[]);
            let at = nib.a.add("NSAttributedString");
            nib.a.obj(at, "NSString", s);
            nib.a.obj(at, "NSAttributes", attrs);
            nib.a.obj(id, "UIAttributedTitle", at);
        }
        if let Some(p) = e.attr("prompt") {
            let s = self.text(nib, p, e, "prompt");
            nib.a.obj(id, "UIPrompt", s);
        }
        for (key, single, plural) in [
            (
                "leftBarButtonItem",
                "UILeftBarButtonItem",
                "UILeftBarButtonItems",
            ),
            (
                "rightBarButtonItem",
                "UIRightBarButtonItem",
                "UIRightBarButtonItems",
            ),
        ] {
            let mut items = Vec::new();
            if let Some(b) = e.keyed("barButtonItem", key) {
                items.push(self.bar_button(nib, b)?);
            }
            let plural_key = if key.starts_with("left") {
                "leftBarButtonItems"
            } else {
                "rightBarButtonItems"
            };
            if let Some(arr) = e
                .children
                .iter()
                .find(|c| c.name == plural_key || c.attr("key") == Some(plural_key))
            {
                for b in arr.children_named("barButtonItem") {
                    items.push(self.bar_button(nib, b)?);
                }
            }
            if !items.is_empty() {
                nib.a.obj(id, single, items[0]);
                let arr = nib.a.array("NSArray", &items);
                nib.a.obj(id, plural, arr);
            }
        }
        if let Some(b) = e.keyed("barButtonItem", "backBarButtonItem") {
            let bid = self.bar_button(nib, b)?;
            nib.a.obj(id, "UIBackBarButtonItem", bid);
        }
        let empty = nib.a.array("NSArray", &[]);
        nib.a.obj(id, "UICenterItemGroups", empty);
        let ltdm = match e.attr("largeTitleDisplayMode") {
            Some("always") => 1,
            Some("never") => 2,
            _ => 0,
        };
        nib.a.int(id, "UILargeTitleDisplayMode", ltdm);
        if let Some(b) = bar {
            nib.a.obj(id, "UINavigationBar", b);
        }
        Ok(id)
    }

    fn gesture(&self, nib: &mut Nib, e: &Element) -> R<Id> {
        let class = lookup(GESTURES, &e.name).unwrap();
        let id = match e
            .attr("id")
            .and_then(|i| nib.local.get(&Ref::Obj(i.to_string())).copied())
        {
            Some(x) => x,
            None => self.alloc(nib, e),
        };
        nib.all.push(id);
        nib.a.int(id, "UIGestureRecognizer.allowedTouchTypes", 15);
        nib.a
            .boolean(id, "UIGestureRecognizer.requiresExclusiveTouchType", true);
        if no(e, "cancelsTouchesInView") {
            nib.a
                .boolean(id, "UIGestureRecognizer.cancelsTouchesInView", false);
        }
        match class {
            "UITapGestureRecognizer" => {
                let imp = nib.a.add("UITapRecognizer");
                if let Some(n) = e
                    .attr("numberOfTapsRequired")
                    .and_then(|v| v.parse::<i64>().ok())
                {
                    nib.a.int(imp, "UINumberOfTaps", n);
                }
                nib.a.obj(id, "UITapGestureRecognizer._imp", imp);
            }
            "UILongPressGestureRecognizer" => {
                if let Some(d) = f(e, "minimumPressDuration") {
                    nib.a
                        .f64(id, "UILongPressGestureRecognizer.minimumPressDuration", d);
                }
            }
            _ => {}
        }
        self.finish_class(nib, id, e, class);
        Ok(id)
    }

    /// Outlets, outlet collections and actions declared on `els`. Segues are
    /// handled by the storyboard layer.
    fn connections_for(&self, nib: &mut Nib, els: &[&Element]) -> R<()> {
        for e in els {
            let Some(conns) = e.child("connections") else {
                continue;
            };
            let source_ib = e.attr("id").unwrap_or("").to_string();
            for c in &conns.children {
                match c.name.as_str() {
                    "outlet" => {
                        let (Some(p), Some(d)) = (c.attr("property"), c.attr("destination")) else {
                            continue;
                        };
                        let s = nib.resolve(&Ref::Obj(source_ib.clone()));
                        let dd = nib.resolve(&Ref::Obj(d.to_string()));
                        nib.outlet(p, s, dd);
                    }
                    "outletCollection" => {
                        let (Some(p), Some(d)) = (c.attr("property"), c.attr("destination")) else {
                            continue;
                        };
                        let s = nib.resolve(&Ref::Obj(source_ib.clone()));
                        let dd = nib.resolve(&Ref::Obj(d.to_string()));
                        let class = c.attr("collectionClass").unwrap_or("NSArray").to_string();
                        nib.outlet_collections
                            .entry((s, p.to_string()))
                            .or_insert((Vec::new(), class))
                            .0
                            .push(dd);
                    }
                    "action" => {
                        let (Some(sel), Some(d)) = (c.attr("selector"), c.attr("destination"))
                        else {
                            continue;
                        };
                        let s = nib.resolve(&Ref::Obj(source_ib.clone()));
                        let dd = nib.resolve(&Ref::Obj(d.to_string()));
                        let mask =
                            if lookup(GESTURES, &e.name).is_some() || e.name == "barButtonItem" {
                                None
                            } else {
                                Some(event_mask(c.attr("eventType").unwrap_or("touchUpInside"))?)
                            };
                        nib.event(sel, s, dd, mask);
                    }
                    "segue" => {}
                    other => return Err(format!("connection <{other}> is not supported")),
                }
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------- xib

    fn xib(&self) -> R<Vec<u8>> {
        let objects = self.doc.child("objects").ok_or("xib has no <objects>")?;
        let mut nib = Nib::new(None);
        // Placeholders beyond the two standard ones.
        for p in objects.children_named("placeholder") {
            let pid = p.attr("placeholderIdentifier").unwrap_or("");
            let ib = p.attr("id").unwrap_or("");
            match pid {
                "IBFilesOwner" => {
                    nib.local.insert(Ref::Obj(ib.to_string()), nib.files_owner);
                }
                "IBFirstResponder" => {
                    nib.local
                        .insert(Ref::Obj(ib.to_string()), nib.first_responder);
                }
                other => {
                    let px = nib.a.add("UIProxyObject");
                    nib.a.str_key(px, "UIProxiedObjectIdentifier", other);
                    nib.local.insert(Ref::Obj(ib.to_string()), px);
                    nib.top.push(px);
                    nib.all.push(px);
                }
            }
        }
        let mut els = Vec::new();
        for o in &objects.children {
            if o.name != "placeholder" {
                collect_ids(o, &mut els, true, true);
            }
        }
        for e in &els {
            self.alloc(&mut nib, e);
        }
        for o in &objects.children {
            if o.name == "placeholder" {
                continue;
            }
            let id = if view_class(o).is_some() {
                self.view(&mut nib, o)?
            } else if lookup(GESTURES, &o.name).is_some() {
                self.gesture(&mut nib, o)?
            } else if o.name == "barButtonItem" {
                self.bar_button(&mut nib, o)?
            } else if o.name == "customObject" {
                let id = nib.a.add("UICustomObject");
                if let Some(i) = o.attr("id") {
                    nib.local.insert(Ref::Obj(i.to_string()), id);
                }
                nib.all.push(id);
                self.finish_class(&mut nib, id, o, "NSObject");
                id
            } else if controller_class(o).is_some() {
                return Err(format!(
                    "view controllers in xibs (<{}>) are not supported yet",
                    o.name
                ));
            } else {
                return Err(format!("unsupported top-level object <{}>", o.name));
            };
            nib.top.push(id);
        }
        let mut all_with_conn = Vec::new();
        for o in &objects.children {
            o.walk(&mut |x| {
                if x.child("connections").is_some() && x.attr("id").is_some() {
                    all_with_conn.push(x);
                }
            });
        }
        self.connections_for(&mut nib, &all_with_conn)?;
        if !nib.upstream.is_empty() {
            return Err(format!(
                "references to unknown objects: {:?}",
                nib.upstream.iter().map(|u| &u.1).collect::<Vec<_>>()
            ));
        }
        Ok(nib.finish())
    }

    // ------------------------------------------------------------- storyboard

    fn scene_vcs(&self) -> Vec<&'d Element> {
        let mut out = Vec::new();
        if let Some(scenes) = self.doc.child("scenes") {
            for s in scenes.children_named("scene") {
                if let Some(objs) = s.child("objects") {
                    for o in &objs.children {
                        if o.attr("sceneMemberID") == Some("viewController") {
                            out.push(o);
                        }
                    }
                }
            }
        }
        out
    }

    fn scene_extras(&self, vc: &Element) -> Vec<&'d Element> {
        // Other top-level scene objects (gesture recognizers, bar items, views).
        let vc_id = vc.attr("id").unwrap_or("");
        let mut out = Vec::new();
        if let Some(scenes) = self.doc.child("scenes") {
            for s in scenes.children_named("scene") {
                if let Some(objs) = s.child("objects")
                    && objs.children.iter().any(|o| o.attr("id") == Some(vc_id))
                {
                    for o in &objs.children {
                        if o.attr("sceneMemberID").is_none()
                            && o.name != "placeholder"
                            && (lookup(GESTURES, &o.name).is_some()
                                || view_class(o).is_some()
                                || o.name == "barButtonItem")
                        {
                            out.push(o);
                        }
                    }
                }
            }
        }
        out
    }

    fn segues_of(e: &Element) -> Vec<&Element> {
        let mut out = Vec::new();
        e.walk(&mut |x| {
            if let Some(c) = x.child("connections") {
                out.extend(c.children_named("segue"));
            }
        });
        out
    }

    fn storyboard(&self) -> R<(Nibs, Plist)> {
        let vcs = self.scene_vcs();
        if vcs.is_empty() {
            return Err("storyboard has no view controllers".into());
        }
        // Which controllers get their own nib.
        let initial = self.doc.attr("initialViewController");
        let mut relationship_children: HashSet<String> = HashSet::new();
        let mut entries: Vec<&Element> = Vec::new();
        let mut destinations: HashSet<String> = HashSet::new();
        for vc in &vcs {
            if let Some(c) = vc.child("connections") {
                for s in c.children_named("segue") {
                    if s.attr("kind") == Some("relationship")
                        && let Some(d) = s.attr("destination")
                    {
                        relationship_children.insert(d.to_string());
                    }
                }
            }
            for s in Self::segues_of(vc) {
                if s.attr("kind") != Some("relationship")
                    && let Some(d) = s.attr("destination")
                {
                    destinations.insert(d.to_string());
                }
            }
        }
        for vc in &vcs {
            let id = vc.attr("id").unwrap_or("");
            if Some(id) == initial
                || vc.attr("storyboardIdentifier").is_some()
                || destinations.contains(id)
                || !relationship_children.contains(id)
            {
                entries.push(vc);
            }
        }
        let nib_name = |vc: &Element| -> String {
            vc.attr("storyboardIdentifier")
                .map(str::to_string)
                .unwrap_or_else(|| {
                    format!(
                        "{}-{}",
                        controller_class(vc).unwrap_or("UIViewController"),
                        vc.attr("id").unwrap_or("")
                    )
                })
        };
        let names: HashMap<String, String> = vcs
            .iter()
            .map(|v| (v.attr("id").unwrap_or("").to_string(), nib_name(v)))
            .collect();
        let mut files = Vec::new();
        let mut map = Plist::dict();
        for vc in &entries {
            let name = nib_name(vc);
            let (bytes, view_nibs) = self.vc_nib(vc, &names, &relationship_children)?;
            files.push((name.clone(), bytes));
            files.extend(view_nibs);
            map.insert(&name, Plist::Str(name.clone()));
        }
        let mut info = Plist::dict()
            .set("UIStoryboardVersion", Plist::Int(1))
            .set("UIViewControllerIdentifiersToNibNames", map);
        let mut refs = Plist::dict();
        let mut any_ref = false;
        for vc in vcs.iter().filter(|v| v.name == "viewControllerPlaceholder") {
            let mut r = Plist::dict().set(
                "UIReferencedStoryboardName",
                Plist::Str(vc.attr("storyboardName").unwrap_or("").to_string()),
            );
            if let Some(i) = vc.attr("referencedIdentifier") {
                r.insert(
                    "UIReferencedControllerIdentifier",
                    Plist::Str(i.to_string()),
                );
            }
            if let Some(b) = vc.attr("bundleIdentifier") {
                r.insert(
                    "UIReferencedStoryboardBundleIdentifier",
                    Plist::Str(b.to_string()),
                );
            }
            refs.insert(&nib_name(vc), r);
            any_ref = true;
        }
        if any_ref {
            info.insert(
                "UIViewControllerIdentifiersToExternalStoryboardReferences",
                refs,
            );
        }
        if let Some(i) = initial
            && let Some(n) = names.get(i)
        {
            info.insert(
                "UIStoryboardDesignatedEntryPointIdentifier",
                Plist::Str(n.clone()),
            );
        }
        Ok((files, info))
    }

    fn vc_nib(
        &self,
        entry: &Element,
        names: &HashMap<String, String>,
        relationship_children: &HashSet<String>,
    ) -> R<(Vec<u8>, Nibs)> {
        let mut nib = Nib::new(None);
        let mut view_nibs = Vec::new();
        let sb_string = nib.a.string("UIStoryboardPlaceholder");
        let entry_id = self.encode_vc(
            &mut nib,
            entry,
            None,
            names,
            relationship_children,
            &mut view_nibs,
            sb_string,
        )?;
        nib.outlet("sceneViewController", nib.files_owner, entry_id);
        let _ = relationship_children;
        Ok((nib.finish(), view_nibs))
    }

    /// A storyboard reference: UIKit swaps the placeholder for the controller it
    /// names in another storyboard (Info.plist maps it there).
    fn encode_reference(
        &self,
        nib: &mut Nib,
        vc: &Element,
        parent: Option<Id>,
        names: &HashMap<String, String>,
        sb_string: Id,
    ) -> R<Id> {
        if vc.attr("storyboardName").is_none() {
            return Err("a storyboard reference without a storyboard name".into());
        }
        let proxy = nib.a.add("UIProxyObject");
        nib.a.obj(proxy, "UIProxiedObjectIdentifier", sb_string);
        nib.top.push(proxy);
        nib.all.push(proxy);
        let id = nib.a.add("UIStoryboardViewControllerPlaceholder");
        let name = names
            .get(vc.attr("id").unwrap_or(""))
            .cloned()
            .unwrap_or_default();
        nib.a.str_key(id, "UIStoryboardIdentifier", &name);
        match parent {
            Some(p) => nib.a.obj(id, "UIParentViewController", p),
            None => nib.top.push(id),
        }
        nib.all.push(id);
        // Its tab bar item still belongs to the tab bar that shows it.
        if let Some(tb) = vc.keyed("tabBarItem", "tabBarItem") {
            self.tab_bar_item(nib, tb)?;
        }
        Ok(id)
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_vc(
        &self,
        nib: &mut Nib,
        vc: &Element,
        parent: Option<Id>,
        names: &HashMap<String, String>,
        rel: &HashSet<String>,
        view_nibs: &mut Vec<(String, Vec<u8>)>,
        sb_string: Id,
    ) -> R<Id> {
        if vc.name == "viewControllerPlaceholder" {
            return self.encode_reference(nib, vc, parent, names, sb_string);
        }
        let base = controller_class(vc)
            .ok_or_else(|| format!("<{}> is not a supported view controller", vc.name))?;
        if matches!(
            vc.name.as_str(),
            "pageViewController" | "avPlayerViewController" | "hostingController"
        ) {
            return Err(format!("<{}> scenes are not supported yet", vc.name));
        }
        let vc_ib = vc.attr("id").unwrap_or("").to_string();
        let proxy = nib.a.add("UIProxyObject");
        nib.a.obj(proxy, "UIProxiedObjectIdentifier", sb_string);
        nib.top.push(proxy);
        nib.all.push(proxy);
        let id = self.alloc(nib, vc);
        if parent.is_none() {
            nib.top.push(id);
        }
        nib.all.push(id);

        // Children through relationship segues, in segue order.
        let mut children: Vec<(String, &Element)> = Vec::new();
        if let Some(c) = vc.child("connections") {
            for s in c.children_named("segue") {
                if s.attr("kind") == Some("relationship") {
                    let d = s.attr("destination").unwrap_or("");
                    let dest = self
                        .by_id
                        .get(d)
                        .copied()
                        .ok_or_else(|| format!("segue to unknown controller {d}"))?;
                    children.push((s.attr("relationship").unwrap_or("").to_string(), dest));
                }
            }
        }
        let _ = rel;
        // Segue templates owned by this controller (manual, view-triggered, embed, bar items).
        let mut templates: Vec<(Id, &Element)> = Vec::new();
        for s in Self::segues_of(vc) {
            let kind = s.attr("kind").unwrap_or("");
            if kind == "relationship" {
                continue;
            }
            let sid = s.attr("id").unwrap_or("").to_string();
            let dest = s.attr("destination").unwrap_or("");
            let dest_name = names.get(dest).cloned().unwrap_or_default();
            let t = match kind {
                "show" | "push" | "showDetail" => {
                    let t = nib.a.add("UIStoryboardShowSegueTemplate");
                    if let Some(i) = s.attr("identifier") {
                        nib.a.str_key(t, "UIIdentifier", i);
                    }
                    nib.a
                        .str_key(t, "UIDestinationViewControllerIdentifier", &dest_name);
                    nib.a.str_key(
                        t,
                        "UIActionName",
                        if kind == "showDetail" {
                            "showDetailViewController:sender:"
                        } else {
                            "showViewController:sender:"
                        },
                    );
                    t
                }
                "presentation" | "modal" | "popoverPresentation" => {
                    let t = nib.a.add(if kind == "popoverPresentation" {
                        "UIStoryboardPopoverPresentationSegueTemplate"
                    } else {
                        "UIStoryboardPresentationSegueTemplate"
                    });
                    if let Some(i) = s.attr("identifier") {
                        nib.a.str_key(t, "UIIdentifier", i);
                    }
                    nib.a
                        .str_key(t, "UIDestinationViewControllerIdentifier", &dest_name);
                    if let Some(p) = s.attr("modalPresentationStyle") {
                        nib.a.int(
                            t,
                            "UIModalPresentationStyle",
                            match p {
                                "fullScreen" => 0,
                                "pageSheet" => 1,
                                "formSheet" => 2,
                                "currentContext" => 3,
                                "custom" => 4,
                                "overFullScreen" => 5,
                                "overCurrentContext" => 6,
                                "popover" => 7,
                                "none" => -1,
                                _ => -2,
                            },
                        );
                    }
                    if let Some(p) = s.attr("modalTransitionStyle") {
                        nib.a.int(
                            t,
                            "UIModalTransitionStyle",
                            match p {
                                "flipHorizontal" => 1,
                                "crossDissolve" => 2,
                                "partialCurl" => 3,
                                _ => 0,
                            },
                        );
                    }
                    if no(s, "animates") {
                        nib.a.boolean(t, "UIAnimates", false);
                    }
                    t
                }
                "embed" => {
                    let t = nib.a.add("UIStoryboardEmbedSegueTemplate");
                    if let Some(i) = s.attr("identifier") {
                        nib.a.str_key(t, "UIIdentifier", i);
                    }
                    nib.a
                        .str_key(t, "UIDestinationViewControllerIdentifier", &dest_name);
                    nib.a.boolean(t, "UIPerformOnViewLoad", true);
                    nib.a.nil(t, "UIContainerView");
                    t
                }
                "custom" => {
                    let t = nib.a.add("UIStoryboardSegueTemplate");
                    if let Some(i) = s.attr("identifier") {
                        nib.a.str_key(t, "UIIdentifier", i);
                    }
                    if let Some(cn) = self.class_name(s) {
                        nib.a.str_key(t, "UISegueClassName", &cn);
                    }
                    nib.a
                        .str_key(t, "UIDestinationViewControllerIdentifier", &dest_name);
                    t
                }
                "unwind" => continue,
                other => return Err(format!("segue kind {other} is not supported")),
            };
            nib.local.insert(Ref::Segue(sid), t);
            templates.push((t, s));
        }

        // Controller-owned items must exist before resolving outlets and actions.
        let toolbar_items = vc
            .children
            .iter()
            .find(|c| c.name == "toolbarItems" || c.attr("key") == Some("toolbarItems"));
        if let Some(toolbar) = toolbar_items {
            let mut items = Vec::new();
            for button in toolbar.children_named("barButtonItem") {
                items.push(self.bar_button(nib, button)?);
            }
            let array = nib.a.array("NSArray", &items);
            nib.a.obj(id, "UIToolbarItems", array);
        }
        let navbar_el = vc.keyed("navigationBar", "navigationBar");
        if let Some(tb) = vc.keyed("tabBarItem", "tabBarItem") {
            let t = self.tab_bar_item(nib, tb)?;
            nib.a.obj(id, "UITabBarItem", t);
        }
        if base == "UITabBarController" {
            let mut kids = Vec::new();
            for (_, child) in &children {
                kids.push(self.encode_vc(
                    nib,
                    child,
                    Some(id),
                    names,
                    rel,
                    view_nibs,
                    sb_string,
                )?);
            }
            let arr = nib.a.array("NSMutableArray", &kids);
            nib.a.obj(id, "UIChildViewControllers", arr);
            if let Some(tb) = vc.keyed("tabBar", "tabBar") {
                let mut els = Vec::new();
                collect_ids(tb, &mut els, true, true);
                for el in &els {
                    if !nib
                        .local
                        .contains_key(&Ref::Obj(el.attr("id").unwrap_or("").to_string()))
                    {
                        self.alloc(nib, el);
                    }
                }
                let tbid = self.view(nib, tb)?;
                nib.a.obj(tbid, "UIDelegate", id);
                let items: Vec<Id> = children
                    .iter()
                    .filter_map(|(_, c)| {
                        c.keyed("tabBarItem", "tabBarItem")
                            .and_then(|t| t.attr("id"))
                            .and_then(|i| nib.local.get(&Ref::Obj(i.to_string())).copied())
                    })
                    .collect();
                let arr = nib.a.array("NSArray", &items);
                nib.a.obj(tbid, "UIItems", arr);
                nib.a.int(tbid, "UIBarTranslucence", 1);
                nib.a.obj(id, "UITabBar", tbid);
            }
            let arr = nib.a.array("NSMutableArray", &kids);
            nib.a.obj(id, "UICustomizableViewControllers", arr);
            let arr = nib.a.array("NSMutableArray", &kids);
            nib.a.obj(id, "UIViewControllers", arr);
        }
        if base == "UINavigationController" {
            let bar_id = match navbar_el {
                Some(nb) => {
                    let mut els = Vec::new();
                    collect_ids(nb, &mut els, true, true);
                    for el in &els {
                        self.alloc(nib, el);
                    }
                    Some(self.view(nib, nb)?)
                }
                None => None,
            };
            if let Some(p) = parent {
                nib.a.obj(id, "UIParentViewController", p);
            }
            let mut kids = Vec::new();
            for (relname, child) in &children {
                if relname == "rootViewController" {
                    kids.push(self.encode_vc_in_nav(
                        nib, child, id, bar_id, names, rel, view_nibs, sb_string,
                    )?);
                }
            }
            let arr = nib.a.array("NSMutableArray", &kids);
            nib.a.obj(id, "UIChildViewControllers", arr);
            let arr = nib.a.array("NSMutableArray", &kids);
            nib.a.obj(id, "UIViewControllers", arr);
            if let Some(b) = bar_id {
                let items: Vec<Id> = children
                    .iter()
                    .filter_map(|(_, c)| {
                        c.keyed("navigationItem", "navigationItem")
                            .and_then(|t| t.attr("id"))
                            .and_then(|i| nib.local.get(&Ref::Obj(i.to_string())).copied())
                    })
                    .collect();
                let arr = nib.a.array("NSMutableArray", &items);
                nib.a.obj(b, "UIItems", arr);
                nib.a.obj(b, "UIDelegate", id);
                nib.a.int(b, "UIBarPosition", 2);
                nib.a.int(b, "UIBarTranslucence", 1);
                nib.a.obj(id, "UINavigationBar", b);
            }
            if let Some(tb) = vc.keyed("toolbar", "toolbar") {
                let mut els = Vec::new();
                collect_ids(tb, &mut els, true, true);
                for el in &els {
                    self.alloc(nib, el);
                }
                let t = self.view(nib, tb)?;
                nib.a.obj(id, "UIToolbar", t);
            }
            if yes(vc, "navigationBarHidden") {
                nib.a.boolean(id, "UINavigationBarHidden", true);
            }
            if yes(vc, "toolbarHidden") || vc.keyed("toolbar", "toolbar").is_none() {
                nib.a.boolean(id, "UIToolbarShown", false);
            }
        } else if base == "UISplitViewController" {
            // Columns in UIKit's order whatever the segues' order: primary
            // (master), supplementary, secondary (detail).
            let mut kids = Vec::new();
            for column in [
                "masterViewController",
                "supplementaryViewController",
                "detailViewController",
            ] {
                for (relname, child) in &children {
                    if relname == column {
                        kids.push(self.encode_vc(
                            nib,
                            child,
                            Some(id),
                            names,
                            rel,
                            view_nibs,
                            sb_string,
                        )?);
                    }
                }
            }
            if let Some(sbid) = vc.attr("storyboardIdentifier") {
                nib.a.str_key(id, "UIStoryboardIdentifier", sbid);
            }
            let arr = nib.a.array("NSMutableArray", &kids);
            nib.a.obj(id, "UIChildViewControllers", arr);
            if yes(vc, "extendedLayoutIncludesOpaqueBars")
                && !nib.a.has(id, "UIKeyExtendedLayoutIncludesOpaqueBars")
            {
                nib.a.int(id, "UIKeyExtendedLayoutIncludesOpaqueBars", 1);
            }
            let style = if children
                .iter()
                .any(|(r, _)| r == "supplementaryViewController")
            {
                2
            } else if yes(vc, "allowDoubleColumnStyle") {
                1
            } else {
                0
            };
            nib.a.int(id, "UISplitViewControllerStyle", style);
            nib.a.int(
                id,
                "UISplitViewControllerPrimaryEdge",
                (vc.attr("primaryEdge") == Some("trailing")) as i64,
            );
            nib.a.int(
                id,
                "UISplitViewControllerPrimaryBackgroundStyle",
                (vc.attr("primaryBackgroundStyle") == Some("sidebar")) as i64,
            );
            let display = match vc.attr("preferredDisplayMode").unwrap_or("") {
                "secondaryOnly" | "primaryHidden" => 1,
                "beside" | "oneBesideSecondary" | "allVisible" => 2,
                "oneOverSecondary" | "primaryOverlay" => 3,
                "twoBesideSecondary" => 4,
                "twoOverSecondary" => 5,
                "twoDisplaceSecondary" => 6,
                _ => 0,
            };
            nib.a
                .int(id, "UISplitViewControllerPreferredDisplayMode", display);
            let behavior = match vc.attr("behavior").unwrap_or("") {
                "tile" => 1,
                "overlay" => 2,
                "displace" => 3,
                _ => 0,
            };
            nib.a
                .int(id, "UISplitViewControllerPreferredSplitBehavior", behavior);
            if let Some(p) = parent {
                nib.a.obj(id, "UIParentViewController", p);
            }
        } else {
            self.content_vc(nib, id, vc, parent, None, &templates, view_nibs)?;
        }
        if base == "UITabBarController"
            && let Some(p) = parent
        {
            nib.a.obj(id, "UIParentViewController", p);
        }
        if let Some(t) = vc.attr("title")
            && !nib.a.has(id, "UITitle")
        {
            nib.a.str_key(id, "UITitle", t);
        }
        if let Some(sbid) = vc.attr("storyboardIdentifier")
            && !nib.a.has(id, "UIStoryboardIdentifier")
        {
            nib.a.str_key(id, "UIStoryboardIdentifier", sbid);
        }
        if !templates.is_empty() && !nib.a.has(id, "UIStoryboardSegueTemplates") {
            let ts: Vec<Id> = templates.iter().map(|(t, _)| *t).collect();
            let arr = nib.a.array("NSArray", &ts);
            nib.a.obj(id, "UIStoryboardSegueTemplates", arr);
        }
        self.finish_class(nib, id, vc, base);
        // Connections local to this nib.
        nib.outlet("storyboard", id, proxy);
        if let Some(c) = vc.child("connections") {
            for o in c.children_named("outlet") {
                if let (Some(p), Some(d)) = (o.attr("property"), o.attr("destination"))
                    && let Some(dd) = nib.local.get(&Ref::Obj(d.to_string())).copied()
                {
                    nib.outlet(p, id, dd);
                }
            }
        }
        for (t, _) in &templates {
            nib.outlet("viewController", *t, id);
            nib.all.push(*t);
        }
        // Controller-owned bar buttons can send actions or trigger segues.
        for group in vc
            .keyed("navigationItem", "navigationItem")
            .into_iter()
            .chain(toolbar_items)
        {
            let mut items = Vec::new();
            group.walk(&mut |x| {
                if x.name == "barButtonItem" {
                    items.push(x);
                }
            });
            for b in items {
                let bid = nib.resolve(&Ref::Obj(b.attr("id").unwrap_or("").to_string()));
                if let Some(c) = b.child("connections") {
                    for s in c.children_named("segue") {
                        if let Some(t) = s
                            .attr("id")
                            .and_then(|i| nib.local.get(&Ref::Segue(i.to_string())).copied())
                        {
                            nib.event("perform:", bid, t, None);
                        }
                    }
                    for a in c.children_named("action") {
                        if let (Some(sel), Some(d)) = (a.attr("selector"), a.attr("destination")) {
                            let dd = nib.resolve(&Ref::Obj(d.to_string()));
                            nib.event(sel, bid, dd, None);
                        }
                    }
                }
            }
        }
        let _ = vc_ib;
        Ok(id)
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_vc_in_nav(
        &self,
        nib: &mut Nib,
        vc: &Element,
        nav: Id,
        bar: Option<Id>,
        names: &HashMap<String, String>,
        rel: &HashSet<String>,
        view_nibs: &mut Vec<(String, Vec<u8>)>,
        sb_string: Id,
    ) -> R<Id> {
        let id = self.encode_vc(nib, vc, Some(nav), names, rel, view_nibs, sb_string)?;
        if let (Some(b), Some(ni)) = (
            bar,
            vc.keyed("navigationItem", "navigationItem")
                .and_then(|n| n.attr("id"))
                .and_then(|i| nib.local.get(&Ref::Obj(i.to_string())).copied()),
        ) && !nib.a.has(ni, "UINavigationBar")
        {
            nib.a.obj(ni, "UINavigationBar", b);
        }
        Ok(id)
    }

    /// A controller with a view: navigation item, the view nib and its
    /// external objects, parent, segue templates.
    #[allow(clippy::too_many_arguments)]
    fn content_vc(
        &self,
        nib: &mut Nib,
        id: Id,
        vc: &Element,
        parent: Option<Id>,
        _bar: Option<Id>,
        templates: &[(Id, &Element)],
        view_nibs: &mut Vec<(String, Vec<u8>)>,
    ) -> R<()> {
        if let Some(ni) = vc.keyed("navigationItem", "navigationItem") {
            let n = self.navigation_item(nib, ni, None)?;
            nib.a.obj(id, "UINavigationItem", n);
        }
        let view = vc
            .children
            .iter()
            .find(|c| c.attr("key") == Some("view") && view_class(c).is_some());
        let vc_ib = vc.attr("id").unwrap_or("").to_string();
        if let Some(v) = view {
            let view_ib = v.attr("id").unwrap_or("");
            let name = format!("{vc_ib}-view-{view_ib}");
            let mut vn = Nib::new(None);
            let mut els = Vec::new();
            collect_ids(v, &mut els, true, true);
            let extras = self.scene_extras(vc);
            for x in &extras {
                collect_ids(x, &mut els, true, true);
            }
            for el in &els {
                self.alloc(&mut vn, el);
            }
            let vid = self.view(&mut vn, v)?;
            vn.top.push(vid);
            for x in &extras {
                let xid = if lookup(GESTURES, &x.name).is_some() {
                    self.gesture(&mut vn, x)?
                } else if x.name == "barButtonItem" {
                    self.bar_button(&mut vn, x)?
                } else {
                    self.view(&mut vn, x)?
                };
                vn.top.push(xid);
            }
            // Outlets of the controller pointing into its view.
            let mut vc_conns: Vec<&Element> = Vec::new();
            if let Some(c) = vc.child("connections") {
                vc_conns.extend(c.children.iter().filter(|x| {
                    x.name == "outlet" || x.name == "outletCollection" || x.name == "action"
                }));
            }
            for c in vc_conns {
                let (Some(d), true) = (c.attr("destination"), c.name != "action") else {
                    continue;
                };
                // Only outlets whose destination is inside the view nib go there.
                if !vn.local.contains_key(&Ref::Obj(d.to_string())) {
                    continue;
                }
                let s = vn.resolve(&Ref::Obj(vc_ib.clone()));
                let dd = vn.resolve(&Ref::Obj(d.to_string()));
                let p = c.attr("property").unwrap_or("");
                if c.name == "outlet" {
                    vn.outlet(p, s, dd);
                } else {
                    let class = c.attr("collectionClass").unwrap_or("NSArray").to_string();
                    vn.outlet_collections
                        .entry((s, p.to_string()))
                        .or_insert((Vec::new(), class))
                        .0
                        .push(dd);
                }
            }
            vn.outlet("view", vn.files_owner, vid);
            self.connections_for(&mut vn, &els)?;
            // View-triggered segues and container views.
            for (t, s) in templates {
                let _ = t;
                let sid = s.attr("id").unwrap_or("").to_string();
                let trigger = els.iter().find(|e| {
                    e.child("connections").is_some_and(|c| {
                        c.children_named("segue")
                            .any(|x| x.attr("id") == Some(sid.as_str()))
                    })
                });
                let Some(trigger) = trigger else { continue };
                let tid = vn.resolve(&Ref::Obj(trigger.attr("id").unwrap_or("").to_string()));
                let up = vn.resolve(&Ref::Segue(sid.clone()));
                match (s.attr("kind"), trigger.name.as_str()) {
                    (Some("embed"), _) => vn.outlet("containerView", up, tid),
                    (_, "tableViewCell") => vn.outlet("selectionSegueTemplate", tid, up),
                    (_, "barButtonItem") => vn.event("perform:", tid, up, None),
                    (_, n) if lookup(GESTURES, n).is_some() => vn.event("perform:", tid, up, None),
                    _ => vn.event("perform:", tid, up, Some(64)),
                }
            }
            let ups = vn.upstream.clone();
            let bytes = vn.finish();
            view_nibs.push((name.clone(), bytes));
            // External objects for the view nib, in the controller's nib.
            let mut pairs = Vec::new();
            for (pname, r) in ups {
                let k = nib.a.string(&pname);
                let target = match &r {
                    Ref::Obj(o) if *o == vc_ib => id,
                    _ => nib.resolve(&r),
                };
                pairs.push((k, target));
            }
            let d = nib.a.dict("NSDictionary", &pairs);
            nib.a.obj(id, "UIExternalObjectsTableForViewLoading", d);
            nib.a.str_key(id, "UINibName", &name);
        }
        if let Some(p) = parent {
            nib.a.obj(id, "UIParentViewController", p);
        }
        if let Some(sbid) = vc.attr("storyboardIdentifier") {
            nib.a.str_key(id, "UIStoryboardIdentifier", sbid);
        }
        if !templates.is_empty() {
            let ts: Vec<Id> = templates.iter().map(|(t, _)| *t).collect();
            let arr = nib.a.array("NSArray", &ts);
            nib.a.obj(id, "UIStoryboardSegueTemplates", arr);
        }
        Ok(())
    }
}

fn num(v: Option<f64>) -> String {
    let v = v.unwrap_or(0.0);
    if v.fract() == 0.0 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

fn text_alignment(v: Option<&str>) -> i64 {
    match v {
        Some("center") => 1,
        Some("right") => 2,
        Some("justified") => 3,
        Some("natural") => 4,
        _ => 0,
    }
}

fn line_break(v: &str) -> i64 {
    match v {
        "wordWrap" => 0,
        "characterWrap" => 1,
        "clip" => 2,
        "headTruncation" => 3,
        "middleTruncation" => 5,
        _ => 4,
    }
}

fn attribute(v: &str) -> Option<i64> {
    Some(match v {
        "left" => 1,
        "right" => 2,
        "top" => 3,
        "bottom" => 4,
        "leading" => 5,
        "trailing" => 6,
        "width" => 7,
        "height" => 8,
        "centerX" => 9,
        "centerY" => 10,
        "lastBaseline" | "baseline" => 11,
        "firstBaseline" => 12,
        "leftMargin" => 13,
        "rightMargin" => 14,
        "topMargin" => 15,
        "bottomMargin" => 16,
        "leadingMargin" => 17,
        "trailingMargin" => 18,
        "centerXWithinMargins" => 19,
        "centerYWithinMargins" => 20,
        _ => return None,
    })
}

fn event_mask(v: &str) -> R<i64> {
    Ok(match v {
        "touchDown" => 1,
        "touchDownRepeat" => 2,
        "touchDragInside" => 4,
        "touchDragOutside" => 8,
        "touchDragEnter" => 16,
        "touchDragExit" => 32,
        "touchUpInside" => 64,
        "touchUpOutside" => 128,
        "touchCancel" => 256,
        "valueChanged" => 4096,
        "primaryActionTriggered" => 8192,
        "menuActionTriggered" => 16384,
        "editingDidBegin" => 65536,
        "editingChanged" => 131072,
        "editingDidEnd" => 262144,
        "editingDidEndOnExit" => 524288,
        other => return Err(format!("event type {other} is not supported")),
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn mangles_swift_class_names() {
        assert_eq!(
            super::mangle("UIKitTemplate", "ViewController"),
            "_TtC13UIKitTemplate14ViewController"
        );
        assert_eq!(
            super::mangle("StoryboardShowcase", "ListViewController"),
            "_TtC18StoryboardShowcase18ListViewController"
        );
    }
}
