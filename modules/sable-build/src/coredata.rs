//! Core Data models (.xcdatamodeld / .xcdatamodel): the open replacement for
//! `momc` and for Xcode's managed object class generation.
//!
//! - Compiles a model into `<Name>.momd/<Version>.mom` (an NSKeyedArchiver of
//!   NSManagedObjectModel, NSEntityDescription, NSAttributeDescription and
//!   NSRelationshipDescription with the keys momc writes, checked against
//!   Xcode 27.2's momc) plus `VersionInfo.plist`.
//! - Generates the Swift sources Xcode generates for entities whose codegen is
//!   "Class Definition" (`<Entity>+CoreDataClass.swift` and
//!   `<Entity>+CoreDataProperties.swift`) or "Category/Extension" (properties only).
use crate::bplist::B;
use crate::fsutil;
use crate::xml::{self, Element};
use sabled::error::ApiError;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn invalid(path: &Path, why: impl std::fmt::Display) -> ApiError {
    ApiError::new(422, "build_failed", format!("{}: {why}", path.display()))
}

/// The versions of a model (one .xcdatamodel, or several inside .xcdatamodeld)
/// and the current one.
pub struct Model {
    pub name: String,
    pub versions: Vec<(String, Element)>,
    pub current: String,
}

pub fn load(path: &Path) -> Result<Model, ApiError> {
    let name = fsutil::stem(path);
    let mut versions = Vec::new();
    let mut current = name.clone();
    if fsutil::ext(path) == "xcdatamodeld" {
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(path)
            .map_err(fsutil::io(path))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| fsutil::ext(p) == "xcdatamodel")
            .collect();
        dirs.sort();
        for d in dirs {
            versions.push((fsutil::stem(&d), parse_contents(&d)?));
        }
        if let Ok(data) = std::fs::read(path.join(".xccurrentversion")) {
            if let Ok(p) = crate::plistw::Plist::parse(&data)
                && let Some(v) = p.str("_XCCurrentVersionName")
            {
                current = fsutil::stem(Path::new(v));
            }
        } else if let Some((v, _)) = versions.first() {
            current = v.clone();
        }
    } else {
        versions.push((name.clone(), parse_contents(path)?));
    }
    if versions.is_empty() {
        return Err(invalid(path, "the model has no versions"));
    }
    Ok(Model {
        name,
        versions,
        current,
    })
}

fn parse_contents(dir: &Path) -> Result<Element, ApiError> {
    let file = dir.join("contents");
    let text = fsutil::read_text(&file)?;
    xml::parse(&text).map_err(|e| invalid(&file, e))
}

fn attr_type(t: &str) -> Option<(i64, &'static str)> {
    Some(match t {
        "Integer 16" => (100, "NSNumber"),
        "Integer 32" => (200, "NSNumber"),
        "Integer 64" => (300, "NSNumber"),
        "Decimal" => (400, "NSDecimalNumber"),
        "Double" => (500, "NSNumber"),
        "Float" => (600, "NSNumber"),
        "String" => (700, "NSString"),
        "Boolean" => (800, "NSNumber"),
        "Date" => (900, "NSDate"),
        "Binary" => (1000, "NSData"),
        "UUID" => (1100, "NSUUID"),
        "URI" => (1200, "NSURL"),
        "Transformable" => (1800, "NSObject"),
        "ObjectID" => (2000, "NSManagedObjectID"),
        "Composite" => (2100, "NSDictionary"),
        _ => return None,
    })
}

/// Keyed-archiver builder: objects with UIDs and class records.
struct Archiver {
    objects: Vec<B>,
    classes: BTreeMap<String, u64>,
    strings: BTreeMap<String, u64>,
}

impl Archiver {
    fn new() -> Archiver {
        Archiver {
            objects: vec![B::Str("$null".into())],
            classes: BTreeMap::new(),
            strings: BTreeMap::new(),
        }
    }
    fn push(&mut self, b: B) -> u64 {
        self.objects.push(b);
        (self.objects.len() - 1) as u64
    }
    fn reserve(&mut self) -> u64 {
        self.push(B::Null)
    }
    fn set(&mut self, uid: u64, b: B) {
        self.objects[uid as usize] = b;
    }
    fn string(&mut self, s: &str) -> u64 {
        if let Some(u) = self.strings.get(s) {
            return *u;
        }
        let u = self.push(B::Str(s.into()));
        self.strings.insert(s.into(), u);
        u
    }
    fn class(&mut self, name: &str, chain: &[&str]) -> u64 {
        if let Some(u) = self.classes.get(name) {
            return *u;
        }
        let mut classes = vec![B::Str(name.into())];
        classes.extend(chain.iter().map(|c| B::Str((*c).into())));
        let u = self.push(B::Dict(vec![
            ("$classes".into(), B::Arr(classes)),
            ("$classname".into(), B::Str(name.into())),
        ]));
        self.classes.insert(name.into(), u);
        u
    }
    fn dict(&mut self, mutable: bool, pairs: Vec<(u64, u64)>) -> u64 {
        let c = if mutable {
            self.class("NSMutableDictionary", &["NSDictionary", "NSObject"])
        } else {
            self.class("NSDictionary", &["NSObject"])
        };
        self.push(B::Dict(vec![
            (
                "NS.keys".into(),
                B::Arr(pairs.iter().map(|p| B::Uid(p.0)).collect()),
            ),
            (
                "NS.objects".into(),
                B::Arr(pairs.iter().map(|p| B::Uid(p.1)).collect()),
            ),
            ("$class".into(), B::Uid(c)),
        ]))
    }
    fn finish(self, root: u64) -> Vec<u8> {
        crate::bplist::write(&B::Dict(vec![
            ("$version".into(), B::Int(100000)),
            ("$archiver".into(), B::Str("NSKeyedArchiver".into())),
            ("$top".into(), B::Dict(vec![("root".into(), B::Uid(root))])),
            ("$objects".into(), B::Arr(self.objects)),
        ]))
    }
}

fn yes(e: &Element, k: &str) -> bool {
    e.attr(k) == Some("YES")
}

/// Compile one model version (the `<model>` element) to .mom bytes.
pub fn compile_version(path: &Path, model: &Element) -> Result<Vec<u8>, ApiError> {
    let mut a = Archiver::new();
    let root = a.reserve();
    let entities: Vec<&Element> = model.children_named("entity").collect();
    let mut entity_uid: BTreeMap<String, u64> = BTreeMap::new();
    for e in &entities {
        let n = e
            .attr("name")
            .ok_or_else(|| invalid(path, "entity without a name"))?;
        entity_uid.insert(n.to_string(), a.reserve());
    }
    // Relationship objects are reserved up front so inverses can refer to each other.
    let mut rel_uid: BTreeMap<(String, String), u64> = BTreeMap::new();
    for e in &entities {
        let en = e.attr("name").unwrap_or("");
        for r in e.children_named("relationship") {
            rel_uid.insert(
                (en.to_string(), r.attr("name").unwrap_or("").to_string()),
                a.reserve(),
            );
        }
    }
    let empty_user_info = a.dict(false, vec![]);
    let attr_class = a.class(
        "NSAttributeDescription",
        &["NSPropertyDescription", "NSObject"],
    );
    let rel_class = a.class(
        "NSRelationshipDescription",
        &["NSPropertyDescription", "NSObject"],
    );
    let entity_class = a.class("NSEntityDescription", &["NSObject"]);
    for e in &entities {
        let en = e.attr("name").unwrap_or("").to_string();
        let me = entity_uid[&en];
        let mut props = Vec::new();
        for p in &e.children {
            let pname = p.attr("name").unwrap_or("").to_string();
            let name_uid = a.string(&pname);
            match p.name.as_str() {
                "attribute" => {
                    let t = p.attr("attributeType").unwrap_or("Undefined");
                    let (code, value_class) = attr_type(t).ok_or_else(|| {
                        invalid(
                            path,
                            format!("attribute {en}.{pname}: type {t} is not supported"),
                        )
                    })?;
                    let class_name = if t == "Transformable" {
                        p.attr("customClassName").unwrap_or(value_class)
                    } else {
                        value_class
                    };
                    let vc = a.string(class_name);
                    let default = match p.attr("defaultValueString") {
                        Some(d) => match code {
                            100 | 200 | 300 => a.push(B::Int(d.parse().unwrap_or(0))),
                            400 | 500 | 600 => a.push(B::Real(d.parse().unwrap_or(0.0))),
                            800 => a.push(B::Bool(d == "YES" || d == "1" || d == "true")),
                            700 => a.string(d),
                            _ => 0,
                        },
                        None => 0,
                    };
                    let optional = yes(p, "optional");
                    let transient = yes(p, "transient");
                    let mut d = vec![
                        (
                            "_P".into(),
                            B::Int(
                                241 | if optional { 2 } else { 0 } | if transient { 4 } else { 0 },
                            ),
                        ),
                        ("NSAttributeType".into(), B::Int(code)),
                        ("NSAttributeValueClassName".into(), B::Uid(vc)),
                        ("NSDefaultValue".into(), B::Uid(default)),
                        ("NSEntity".into(), B::Uid(me)),
                        ("NSFlagsKey".into(), B::Int(0)),
                    ];
                    if optional {
                        d.push(("NSIsOptional".into(), B::Bool(true)));
                    }
                    if transient {
                        d.push(("NSIsTransient".into(), B::Bool(true)));
                    }
                    if yes(p, "allowsExternalBinaryDataStorage") {
                        d.push(("NSAllowsExternalBinaryDataStorage".into(), B::Bool(true)));
                    }
                    let vt = match p.attr("valueTransformerName") {
                        Some(v) => a.string(v),
                        None => 0,
                    };
                    d.extend([
                        ("NSPropertyName".into(), B::Uid(name_uid)),
                        ("NSRenamingIdentifier".into(), B::Uid(name_uid)),
                        ("NSValueTransformerName".into(), B::Uid(vt)),
                        ("$class".into(), B::Uid(attr_class)),
                    ]);
                    let u = a.push(B::Dict(d));
                    props.push((name_uid, u));
                }
                "relationship" => {
                    let u = rel_uid[&(en.clone(), pname.clone())];
                    let dest = p.attr("destinationEntity").unwrap_or("");
                    let dest_uid = *entity_uid.get(dest).ok_or_else(|| {
                        invalid(
                            path,
                            format!("relationship {en}.{pname}: unknown destination {dest}"),
                        )
                    })?;
                    let dest_name = a.string(dest);
                    let inverse = match (p.attr("inverseEntity"), p.attr("inverseName")) {
                        (Some(ie), Some(iname)) => {
                            rel_uid.get(&(ie.to_string(), iname.to_string())).copied()
                        }
                        _ => None,
                    };
                    let inverse_name = match p.attr("inverseName") {
                        Some(n) => a.string(n),
                        None => 0,
                    };
                    let to_many = yes(p, "toMany");
                    let optional = yes(p, "optional");
                    let max = p
                        .attr("maxCount")
                        .and_then(|v| v.parse::<i64>().ok())
                        .unwrap_or(if to_many { 0 } else { 1 });
                    let min = p
                        .attr("minCount")
                        .and_then(|v| v.parse::<i64>().ok())
                        .unwrap_or(if optional || to_many { 0 } else { 1 });
                    let rule = match p.attr("deletionRule") {
                        Some("Nullify") => 1,
                        Some("Cascade") => 2,
                        Some("Deny") => 3,
                        _ => 0,
                    };
                    let mut d = vec![
                        ("_NSDestinationEntityName".into(), B::Uid(dest_name)),
                        ("_NSInverseRelationshipName".into(), B::Uid(inverse_name)),
                        (
                            "_P".into(),
                            B::Int(
                                241 | if optional { 2 } else { 0 }
                                    | if yes(p, "transient") { 4 } else { 0 },
                            ),
                        ),
                        ("NSDeleteRule".into(), B::Int(rule)),
                        ("NSDestinationEntity".into(), B::Uid(dest_uid)),
                        ("NSEntity".into(), B::Uid(me)),
                        ("NSInverseRelationship".into(), B::Uid(inverse.unwrap_or(0))),
                    ];
                    if optional {
                        d.push(("NSIsOptional".into(), B::Bool(true)));
                    }
                    if yes(p, "ordered") {
                        d.push(("NSIsOrdered".into(), B::Bool(true)));
                    }
                    d.extend([
                        ("NSMaxCount".into(), B::Int(max)),
                        ("NSMinCount".into(), B::Int(min)),
                        ("NSPropertyName".into(), B::Uid(name_uid)),
                        ("NSRenamingIdentifier".into(), B::Uid(name_uid)),
                        ("$class".into(), B::Uid(rel_class)),
                    ]);
                    a.set(u, B::Dict(d));
                    props.push((name_uid, u));
                }
                "fetchedProperty" => {
                    return Err(invalid(
                        path,
                        format!("fetched property {en}.{pname} is not supported yet"),
                    ));
                }
                _ => {}
            }
        }
        let props_uid = a.dict(true, props);
        let subs: Vec<(u64, u64)> = entities
            .iter()
            .filter(|x| x.attr("parentEntity") == Some(en.as_str()))
            .map(|x| {
                let n = x.attr("name").unwrap_or("").to_string();
                (0, entity_uid[&n])
            })
            .collect();
        let subs: Vec<(u64, u64)> = subs
            .into_iter()
            .map(|(_, u)| {
                let name = entities
                    .iter()
                    .find(|x| entity_uid[x.attr("name").unwrap_or("")] == u)
                    .and_then(|x| x.attr("name"))
                    .unwrap_or("");
                (a.string(name), u)
            })
            .collect();
        let subs_uid = a.dict(true, subs);
        let name_uid = a.string(&en);
        let class_name = e.attr("representedClassName").unwrap_or("NSManagedObject");
        let class_uid = a.string(class_name);
        let parent = match e.attr("parentEntity") {
            Some(p) => *entity_uid
                .get(p)
                .ok_or_else(|| invalid(path, format!("entity {en}: unknown parent {p}")))?,
            None => 0,
        };
        let mut d = vec![
            ("NSClassNameForEntity".into(), B::Uid(class_uid)),
            ("NSEntityName".into(), B::Uid(name_uid)),
        ];
        if yes(e, "isAbstract") {
            d.push(("NSIsAbstract".into(), B::Bool(true)));
        }
        d.extend([
            ("NSManagedObjectModel".into(), B::Uid(root)),
            ("NSProperties".into(), B::Uid(props_uid)),
            ("NSRenamingIdentifier".into(), B::Uid(name_uid)),
            ("NSSubentities".into(), B::Uid(subs_uid)),
            ("NSSuperentity".into(), B::Uid(parent)),
            ("NSUserInfo".into(), B::Uid(empty_user_info)),
            ("NSVersionHashModifier".into(), B::Uid(0)),
            ("$class".into(), B::Uid(entity_class)),
        ]);
        a.set(me, B::Dict(d));
    }
    let pairs: Vec<(u64, u64)> = entities
        .iter()
        .map(|e| {
            let n = e.attr("name").unwrap_or("").to_string();
            (a.string(&n), entity_uid[&n])
        })
        .collect();
    let entities_uid = a.dict(true, pairs);
    let ident = a.string(
        model
            .attr("userDefinedModelVersionIdentifier")
            .unwrap_or(""),
    );
    let set_class = a.class("NSSet", &["NSObject"]);
    let versions = a.push(B::Dict(vec![
        ("NS.objects".into(), B::Arr(vec![B::Uid(ident)])),
        ("$class".into(), B::Uid(set_class)),
    ]));
    let model_class = a.class("NSManagedObjectModel", &["NSObject"]);
    a.set(
        root,
        B::Dict(vec![
            ("CDMCompilerToolVersion".into(), B::Int(25436)),
            ("CDMCompilerXcodeVersion".into(), B::Int(270200)),
            ("NSEntities".into(), B::Uid(entities_uid)),
            ("NSFetchRequestTemplates".into(), B::Uid(0)),
            ("NSVersionIdentifiers".into(), B::Uid(versions)),
            ("$class".into(), B::Uid(model_class)),
        ]),
    );
    Ok(a.finish(root))
}

/// Write `<dest_dir>/<Name>.momd/` for a model.
pub fn compile(path: &Path, dest_dir: &Path) -> Result<PathBuf, ApiError> {
    let m = load(path)?;
    let momd = dest_dir.join(format!("{}.momd", m.name));
    fsutil::remove(&momd)?;
    for (v, model) in &m.versions {
        let bytes = compile_version(path, model)?;
        fsutil::write(&momd.join(format!("{v}.mom")), bytes)?;
    }
    let info = crate::plistw::Plist::dict().set(
        "NSManagedObjectModel_CurrentVersionName",
        m.current.as_str(),
    );
    fsutil::write(&momd.join("VersionInfo.plist"), info.to_xml())?;
    Ok(momd)
}

fn swift_type(p: &Element) -> String {
    let scalar = yes(p, "usesScalarValueType");
    let opt = |t: &str| format!("{t}?");
    match p.attr("attributeType").unwrap_or("") {
        "Integer 16" if scalar => "Int16".into(),
        "Integer 32" if scalar => "Int32".into(),
        "Integer 64" if scalar => "Int64".into(),
        "Double" if scalar => "Double".into(),
        "Float" if scalar => "Float".into(),
        "Boolean" if scalar => "Bool".into(),
        "Integer 16" | "Integer 32" | "Integer 64" | "Double" | "Float" | "Boolean" => {
            opt("NSNumber")
        }
        "Decimal" => opt("NSDecimalNumber"),
        "String" => opt("String"),
        "Date" => opt("Date"),
        "Binary" => opt("Data"),
        "UUID" => opt("UUID"),
        "URI" => opt("URL"),
        "Transformable" => opt(p.attr("customClassName").unwrap_or("NSObject")),
        "ObjectID" => opt("NSManagedObjectID"),
        _ => opt("NSObject"),
    }
}

fn capitalized(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Generate the Swift sources Xcode generates for the current model version.
/// Returns the written files.
pub fn generate(path: &Path, out_dir: &Path) -> Result<Vec<PathBuf>, ApiError> {
    let m = load(path)?;
    let model = &m
        .versions
        .iter()
        .find(|(v, _)| *v == m.current)
        .unwrap_or(&m.versions[0])
        .1;
    if model.attr("sourceLanguage") == Some("Objective-C") {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    for e in model.children_named("entity") {
        let codegen = e.attr("codeGenerationType").unwrap_or("");
        if codegen != "class" && codegen != "category" {
            continue;
        }
        let en = e.attr("name").unwrap_or("");
        let class = e.attr("representedClassName").unwrap_or(en);
        let class = class.rsplit('.').next().unwrap_or(class);
        let parent_class = match e.attr("parentEntity") {
            Some(p) => model
                .children_named("entity")
                .find(|x| x.attr("name") == Some(p))
                .and_then(|x| x.attr("representedClassName"))
                .unwrap_or(p)
                .to_string(),
            None => "NSManagedObject".into(),
        };
        if codegen == "class" {
            let src = format!(
                "//\n//  {class}+CoreDataClass.swift\n//  Generated by sable build from {model_name}.\n//\n\nimport Foundation\nimport CoreData\n\n@objc({class})\npublic class {class}: {parent_class} {{\n\n}}\n",
                model_name = m.name
            );
            let f = out_dir.join(format!("{class}+CoreDataClass.swift"));
            fsutil::write_if_changed(&f, src)?;
            files.push(f);
        }
        let mut props = String::new();
        let mut accessors = String::new();
        for p in &e.children {
            let name = p.attr("name").unwrap_or("");
            match p.name.as_str() {
                "attribute" => props.push_str(&format!(
                    "    @NSManaged public var {name}: {}\n",
                    swift_type(p)
                )),
                "relationship" => {
                    let dest = p.attr("destinationEntity").unwrap_or("");
                    let dest_class = model
                        .children_named("entity")
                        .find(|x| x.attr("name") == Some(dest))
                        .and_then(|x| x.attr("representedClassName"))
                        .unwrap_or(dest);
                    let dest_class = dest_class.rsplit('.').next().unwrap_or(dest_class);
                    if yes(p, "toMany") {
                        let ordered = yes(p, "ordered");
                        let set = if ordered { "NSOrderedSet" } else { "NSSet" };
                        props.push_str(&format!("    @NSManaged public var {name}: {set}?\n"));
                        let cap = capitalized(name);
                        accessors.push_str(&format!(
                            "\n// MARK: Generated accessors for {name}\nextension {class} {{\n\n    @objc(add{cap}Object:)\n    @NSManaged public func addTo{cap}(_ value: {dest_class})\n\n    @objc(remove{cap}Object:)\n    @NSManaged public func removeFrom{cap}(_ value: {dest_class})\n\n    @objc(add{cap}:)\n    @NSManaged public func addTo{cap}(_ values: {set})\n\n    @objc(remove{cap}:)\n    @NSManaged public func removeFrom{cap}(_ values: {set})\n\n}}\n"
                        ));
                    } else {
                        props.push_str(&format!(
                            "    @NSManaged public var {name}: {dest_class}?\n"
                        ));
                    }
                }
                _ => {}
            }
        }
        let src = format!(
            "//\n//  {class}+CoreDataProperties.swift\n//  Generated by sable build from {model_name}.\n//\n\nimport Foundation\nimport CoreData\n\n\nextension {class} {{\n\n    @nonobjc public class func fetchRequest() -> NSFetchRequest<{class}> {{\n        return NSFetchRequest<{class}>(entityName: \"{en}\")\n    }}\n\n{props}\n}}\n{accessors}\nextension {class} : Identifiable {{\n\n}}\n",
            model_name = m.name
        );
        let f = out_dir.join(format!("{class}+CoreDataProperties.swift"));
        fsutil::write_if_changed(&f, src)?;
        files.push(f);
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    #[test]
    fn compiles_and_generates() {
        let dir = std::env::temp_dir().join(format!("sable-cd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let model = dir.join("M.xcdatamodeld/M.xcdatamodel");
        std::fs::create_dir_all(&model).unwrap();
        std::fs::write(
            model.join("contents"),
            r#"<?xml version="1.0"?><model type="com.apple.IDECoreDataModeler.DataModel" sourceLanguage="Swift" userDefinedModelVersionIdentifier="">
<entity name="Item" representedClassName="Item" codeGenerationType="class">
<attribute name="title" attributeType="String"/><attribute name="count" attributeType="Integer 64" defaultValueString="0" usesScalarValueType="YES"/>
<relationship name="tags" optional="YES" toMany="YES" deletionRule="Nullify" destinationEntity="Tag" inverseName="item" inverseEntity="Tag"/></entity>
<entity name="Tag" representedClassName="Tag" codeGenerationType="class"><relationship name="item" optional="YES" maxCount="1" deletionRule="Nullify" destinationEntity="Item" inverseName="tags" inverseEntity="Item"/></entity></model>"#,
        )
        .unwrap();
        let momd = super::compile(&dir.join("M.xcdatamodeld"), &dir).unwrap();
        let mom = std::fs::read(momd.join("M.mom")).unwrap();
        assert!(mom.starts_with(b"bplist00"));
        assert!(mom.windows(15).any(|w| w == b"NSKeyedArchiver"));
        assert!(mom.windows(20).any(|w| w == b"NSManagedObjectModel"));
        let files = super::generate(&dir.join("M.xcdatamodeld"), &dir.join("gen")).unwrap();
        assert_eq!(files.len(), 4);
        let props = std::fs::read_to_string(dir.join("gen/Item+CoreDataProperties.swift")).unwrap();
        assert!(
            props.contains("@NSManaged public var count: Int64")
                && props.contains("addToTags(_ value: Tag)")
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
