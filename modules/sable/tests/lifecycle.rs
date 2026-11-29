//! Nested deallocs and allocator reuse with the original UI-profile providers.
use sable::{
    engine::{Outcome, Prepared},
    macho::Image,
    objc::instances::Arena,
};

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/bin/firstframe/");

fn link(main: &str, libs: &[&str]) -> Image {
    let read = |n: &str| std::fs::read(format!("{DIR}{n}")).unwrap();
    let libs: Vec<_> = libs.iter().map(|n| read(n)).collect();
    Image::link_main(&read(main), &libs.iter().map(Vec::as_slice).collect::<Vec<_>>()).unwrap()
}
const UI: [&str; 4] = [
    "UIKit.dylib",
    "Foundation.dylib",
    "libobjc.dylib",
    "libSystem.dylib",
];

/// Interpreter run, plus identical outcomes from both x86-64 JIT dispatch modes.
fn run_everywhere(image: &Image, budget: u64) -> Outcome {
    let reference = Prepared::new(image, false).unwrap().run(budget).unwrap();
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    for native in [false, true] {
        let jit = Prepared::new_with_dispatch(image, native).unwrap();
        assert_eq!(jit.run(budget).unwrap(), reference, "dispatch {native}");
    }
    reference
}

#[test]
fn nested_deallocs_tear_down_trees_sets_and_cxx_destruct_graphs() {
    let image = link("lifecycle.macho", &UI);
    let outcome = run_everywhere(&image, 10_000_000);
    assert_eq!(outcome.exit, 0);
    assert_eq!(outcome.stdout, b"LIFECYCLE OK\n");
    assert_eq!(outcome.memory.live_instances(), 0);
}

#[test]
fn dealloc_nesting_is_bounded_by_the_configured_depth() {
    let mut image = link("lifecycle.macho", &UI);
    let mut arena = Arena::DEFAULT;
    arena.dealloc_depth = 3;
    image.objc.as_mut().unwrap().set_arena(arena).unwrap();
    let err = Prepared::new(&image, false)
        .unwrap()
        .run(10_000_000)
        .unwrap_err();
    assert!(err.contains("dealloc nesting exceeds depth 3"), "{err}");
    arena.dealloc_depth = 0;
    assert!(image.objc.as_mut().unwrap().set_arena(arena).is_err());
}

#[test]
fn one_million_allocations_reach_a_steady_state() {
    let image = link("churn-1000000.macho", &["libobjc.dylib", "libSystem.dylib"]);
    let outcome = run_everywhere(&image, 200_000_000);
    assert_eq!(outcome.exit, 0);
    assert_eq!(outcome.stdout, b"CHURN OK\n");
    assert_eq!(outcome.memory.live_instances(), 0);
}

#[test]
fn a_full_arena_returns_nil_instead_of_growing() {
    let mut image = link("churn-1000000.macho", &["libobjc.dylib", "libSystem.dylib"]);
    // The churn ring keeps 64 objects alive; 16 slots per class cannot hold them.
    let mut arena = Arena::DEFAULT;
    arena.counts = [16; 7];
    image.objc.as_mut().unwrap().set_arena(arena).unwrap();
    let outcome = Prepared::new(&image, false)
        .unwrap()
        .run(200_000_000)
        .unwrap();
    assert_eq!(outcome.exit, 2);
}
