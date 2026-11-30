//! The storyboard/xib compiler against the corpus documents: the nib set and
//! Info.plist match ibtool's layout (Xcode 27.2), and every archive decodes.
use std::path::{Path, PathBuf};

fn corpus(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("corpus")
        .join(rel)
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sable-nib-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

/// Decode a NIBArchive: (classes of objects, keys) or panic.
fn decode(data: &[u8]) -> (Vec<String>, Vec<String>) {
    assert_eq!(&data[..10], b"NIBArchive");
    let u = |o: usize| u32::from_le_bytes(data[o..o + 4].try_into().unwrap()) as usize;
    let (oc, oo, kc, ko, vc, vo, cc, co) = (u(18), u(22), u(26), u(30), u(34), u(38), u(42), u(46));
    let varint = |i: &mut usize| {
        let (mut v, mut s) = (0usize, 0);
        loop {
            let b = data[*i];
            *i += 1;
            v |= ((b & 0x7f) as usize) << s;
            s += 7;
            if b & 0x80 != 0 {
                return v;
            }
        }
    };
    let mut keys = Vec::new();
    let mut i = ko;
    for _ in 0..kc {
        let n = varint(&mut i);
        keys.push(String::from_utf8(data[i..i + n].to_vec()).unwrap());
        i += n;
    }
    let mut classes = Vec::new();
    let mut i = co;
    for _ in 0..cc {
        let n = varint(&mut i);
        let extra = varint(&mut i);
        i += 4 * extra;
        classes.push(String::from_utf8(data[i..i + n - 1].to_vec()).unwrap());
        i += n;
    }
    let mut i = vo;
    for _ in 0..vc {
        let k = varint(&mut i);
        assert!(k < kc);
        let t = data[i];
        i += 1;
        i += match t {
            0 => 1,
            1 => 2,
            2 | 6 => 4,
            3 | 7 => 8,
            4 | 5 | 9 => 0,
            8 => varint(&mut i),
            10 => {
                assert!(u(i) < oc, "object reference out of range");
                4
            }
            _ => panic!("bad value type {t}"),
        };
    }
    let mut objs = Vec::new();
    let mut i = oo;
    for _ in 0..oc {
        let c = varint(&mut i);
        let first = varint(&mut i);
        let n = varint(&mut i);
        assert!(first + n <= vc);
        objs.push(classes[c].clone());
    }
    (objs, keys)
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn uikit_template_storyboard() {
    let out = tmp("main");
    sable_build::nib::compile_storyboard(
        &corpus("UIKitTemplate/UIKitTemplate/Base.lproj/Main.storyboard"),
        &out,
        "UIKitTemplate",
    )
    .unwrap();
    assert_eq!(
        names(&out),
        [
            "BYZ-38-t0r-view-8bC-Xf-vdC.nib",
            "Info.plist",
            "UIViewController-BYZ-38-t0r.nib"
        ]
    );
    let vc = std::fs::read(out.join("UIViewController-BYZ-38-t0r.nib")).unwrap();
    let (classes, keys) = decode(&vc);
    assert!(classes.contains(&"UIClassSwapper".to_string()));
    assert!(
        keys.contains(&"UINibName".to_string())
            && keys.contains(&"UIExternalObjectsTableForViewLoading".to_string())
    );
    let text = String::from_utf8_lossy(&vc).to_string();
    assert!(text.contains("_TtC13UIKitTemplate14ViewController"));
    let info = std::fs::read_to_string(out.join("Info.plist")).unwrap();
    assert!(
        info.contains("UIStoryboardDesignatedEntryPointIdentifier")
            && info.contains("UIViewController-BYZ-38-t0r")
    );
    let _ = std::fs::remove_dir_all(out);
}

#[test]
fn showcase_storyboard_matches_ibtool_layout() {
    let out = tmp("showcase");
    sable_build::nib::compile_storyboard(
        &corpus("StoryboardShowcase/StoryboardShowcase/Base.lproj/Main.storyboard"),
        &out,
        "StoryboardShowcase",
    )
    .unwrap();
    // The same nibs ibtool writes for this storyboard.
    assert_eq!(
        names(&out),
        [
            "Info.plist",
            "UITabBarController-tbc-00-ctl.nib",
            "UIViewController-dtl-00-vcl.nib",
            "UIViewController-ref-01-det.nib",
            "ctl-00-vcl-view-ctv-00-viw.nib",
            "dtl-00-vcl-view-dtv-00-viw.nib",
            "lst-00-tvc-view-tbl-00-viw.nib",
            "stc-00-tvc-view-stt-00-tbl.nib",
        ]
    );
    // Static cells: one data source holding sections of rows, cells inline.
    let settings = decode(&std::fs::read(out.join("stc-00-tvc-view-stt-00-tbl.nib")).unwrap());
    for c in [
        "UITableViewDataSource",
        "UITableViewSection",
        "UITableViewRow",
        "UITableViewLabel",
    ] {
        assert!(
            settings.0.contains(&c.to_string()),
            "{c} missing from the static table nib"
        );
    }
    let raw = std::fs::read(out.join("stc-00-tvc-view-stt-00-tbl.nib")).unwrap();
    assert!(String::from_utf8_lossy(&raw).contains("staticDataSource"));
    // Storyboard references: placeholders, resolved through Info.plist.
    let reference = decode(&std::fs::read(out.join("UIViewController-ref-01-det.nib")).unwrap()).0;
    assert!(reference.contains(&"UIStoryboardViewControllerPlaceholder".to_string()));
    let info = std::fs::read(out.join("Info.plist")).unwrap();
    let info = String::from_utf8_lossy(&info);
    assert!(
        info.contains("UIViewControllerIdentifiersToExternalStoryboardReferences")
            && info.contains("UIReferencedControllerIdentifier")
            && info.contains("More")
    );
    for n in names(&out).iter().filter(|n| n.ends_with(".nib")) {
        let (classes, _) = decode(&std::fs::read(out.join(n)).unwrap());
        assert_eq!(classes[0], "NSObject");
    }
    let tab = decode(&std::fs::read(out.join("UITabBarController-tbc-00-ctl.nib")).unwrap()).0;
    for c in [
        "UINavigationController",
        "UINavigationBar",
        "UITabBar",
        "UITabBarItem",
        "UIStoryboardShowSegueTemplate",
    ] {
        assert!(
            tab.contains(&c.to_string()),
            "{c} missing from the tab bar controller nib"
        );
    }
    let list = decode(&std::fs::read(out.join("lst-00-tvc-view-tbl-00-viw.nib")).unwrap()).0;
    assert!(list.contains(&"UITableView".to_string()) && list.contains(&"UINib".to_string()));
    let controls = decode(&std::fs::read(out.join("ctl-00-vcl-view-ctv-00-viw.nib")).unwrap()).0;
    for c in [
        "UIStackView",
        "UIButtonConfiguration",
        "UIStepper",
        "UISwitch",
        "UISlider",
        "UISegmentedControl",
        "NSLayoutConstraint",
        "UILayoutGuide",
        "UIRuntimeEventConnection",
    ] {
        assert!(
            controls.contains(&c.to_string()),
            "{c} missing from the controls view nib"
        );
    }
    let _ = std::fs::remove_dir_all(out);
}

#[test]
fn controller_owns_toolbar_and_grouped_navigation_buttons() {
    let dir = tmp("controller-buttons");
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("Main.storyboard");
    std::fs::write(&src, r#"<document initialViewController="vc"><scenes><scene><objects>
        <viewController id="vc" sceneMemberID="viewController" storyboardIdentifier="Article">
            <toolbarItems><barButtonItem id="read" title="Read"><connections>
                <action selector="toggleRead:" destination="vc"/>
            </connections></barButtonItem><barButtonItem id="space" systemItem="flexibleSpace"/></toolbarItems>
            <navigationItem key="navigationItem" id="nav"><rightBarButtonItems>
                <barButtonItem id="next" title="Next"/><barButtonItem id="previous" title="Previous"/>
            </rightBarButtonItems></navigationItem>
            <connections><outlet property="readButton" destination="read"/>
                <outlet property="previousButton" destination="previous"/></connections>
        </viewController></objects></scene></scenes></document>"#).unwrap();
    let out = dir.join("Main.storyboardc");
    sable_build::nib::compile_storyboard(&src, &out, "Reader").unwrap();
    let data = std::fs::read(out.join("Article.nib")).unwrap();
    let (classes, keys) = decode(&data);
    assert_eq!(
        classes.iter().filter(|c| *c == "UIBarButtonItem").count(),
        4
    );
    for key in ["UIToolbarItems", "UIRightBarButtonItems"] {
        assert!(keys.iter().any(|k| k == key), "{key}");
    }
    let text = String::from_utf8_lossy(&data);
    for connection in ["toggleRead:", "readButton", "previousButton"] {
        assert!(text.contains(connection), "{connection}");
    }
    assert!(!text.contains("UpstreamPlaceholder"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn collection_header_and_footer_can_share_a_reuse_identifier() {
    let dir = tmp("collection-supplementary");
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("Collection.xib");
    std::fs::write(
        &src,
        r#"<document><objects><collectionView id="collection">
        <collectionReusableView key="sectionHeaderView" id="header" reuseIdentifier="Section"/>
        <collectionReusableView key="sectionFooterView" id="footer" reuseIdentifier="Section"/>
    </collectionView></objects></document>"#,
    )
    .unwrap();
    let out = dir.join("Collection.nib");
    sable_build::nib::compile_xib(&src, &out, "Reader").unwrap();
    let data = std::fs::read(out).unwrap();
    let (classes, keys) = decode(&data);
    assert_eq!(classes.iter().filter(|c| *c == "UINib").count(), 2);
    for key in [
        "UICollectionViewSupplementaryViewNibDict",
        "UICollectionViewSupplementaryViewPrototypeNibExternalObjects",
    ] {
        assert!(keys.iter().any(|k| k == key), "{key}");
    }
    let text = String::from_utf8_lossy(&data);
    for kind in ["Header", "Footer"] {
        assert!(text.contains(&format!("UICollectionElementKindSection{kind}/Section")));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn xib_with_custom_class_and_outlets() {
    let out = tmp("badge").join("BadgeView.nib");
    sable_build::nib::compile_xib(
        &corpus("StoryboardShowcase/StoryboardShowcase/BadgeView.xib"),
        &out,
        "StoryboardShowcase",
    )
    .unwrap();
    let data = std::fs::read(&out).unwrap();
    let (classes, keys) = decode(&data);
    assert!(
        classes.contains(&"UIClassSwapper".to_string())
            && classes.contains(&"UIRuntimeOutletConnection".to_string())
    );
    assert!(keys.contains(&"UIViewAutolayoutConstraints".to_string()));
    assert!(String::from_utf8_lossy(&data).contains("_TtC18StoryboardShowcase9BadgeView"));
}

#[test]
fn unsupported_elements_fail_clearly() {
    let dir = tmp("bad");
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("Bad.xib");
    std::fs::write(
        &src,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<document type="com.apple.InterfaceBuilder3.CocoaTouch.XIB" version="3.0" targetRuntime="iOS.CocoaTouch">
<objects><placeholder placeholderIdentifier="IBFilesOwner" id="-1"/><view id="v1"><subviews><arscnView id="a1"/></subviews></view></objects></document>"#,
    )
    .unwrap();
    let err = sable_build::nib::compile_xib(&src, &dir.join("Bad.nib"), "M").unwrap_err();
    assert!(err.contains("arscnView"), "{err}");
    let _ = std::fs::remove_dir_all(dir);
}
