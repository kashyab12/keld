//! Nested deallocs and allocator reuse with the original UI-profile providers.
use sable::{
    engine::{Outcome, Prepared},
    macho::Image,
    objc::instances::Arena,
    ui::{Event, Host, sha256},
};

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/bin/firstframe/");

fn link(main: &str, libs: &[&str]) -> Image {
    let read = |n: &str| std::fs::read(format!("{DIR}{n}")).unwrap();
    let libs: Vec<_> = libs.iter().map(|n| read(n)).collect();
    Image::link_main(
        &read(main),
        &libs.iter().map(Vec::as_slice).collect::<Vec<_>>(),
    )
    .unwrap()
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
    let stats = outcome.memory.instance_stats().unwrap();
    // 50 views, holder + other + set, three 15-node graphs with 15 payloads each.
    assert_eq!(stats.live, 0);
    assert!(stats.touched >= 50 + 3 + 30, "{stats:?}");
}

#[test]
fn dealloc_nesting_is_bounded_by_the_configured_depth() {
    let mut image = link("lifecycle.macho", &UI);
    // The view tree is five deep (root plus four levels of subviews).
    for (depth, ok) in [(3, false), (4, false), (5, true), (64, true)] {
        let arena = Arena {
            dealloc_depth: depth,
            ..Arena::DEFAULT
        };
        image.objc.as_mut().unwrap().set_arena(arena).unwrap();
        let result = Prepared::new(&image, false).unwrap().run(10_000_000);
        if ok {
            assert_eq!(result.unwrap().stdout, b"LIFECYCLE OK\n", "depth {depth}");
        } else {
            let err = result.unwrap_err();
            assert!(
                err.contains(&format!("dealloc nesting exceeds depth {depth}")),
                "{err}"
            );
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            for native in [false, true] {
                let jit = Prepared::new_with_dispatch(&image, native).unwrap();
                assert_eq!(jit.run(10_000_000).unwrap_err(), err, "dispatch {native}");
            }
        }
    }
    let arena = Arena {
        dealloc_depth: 0,
        ..Arena::DEFAULT
    };
    assert!(image.objc.as_mut().unwrap().set_arena(arena).is_err());
}

#[test]
fn one_million_allocations_reach_a_steady_state() {
    let image = link("churn-1000000.macho", &["libobjc.dylib", "libSystem.dylib"]);
    let outcome = run_everywhere(&image, 200_000_000);
    assert_eq!(outcome.exit, 0);
    assert_eq!(outcome.stdout, b"CHURN OK\n");
    assert_eq!(outcome.memory.live_instances(), 0);
    let stats = outcome.memory.instance_stats().unwrap();
    // A ring of 64 live objects: every fresh slot of the three classes in use
    // gets touched once, then everything else is reuse from the free lists.
    let arena = Arena::DEFAULT;
    assert!(stats.peak <= 65, "{stats:?}");
    assert_eq!(stats.exhausted, 0);
    assert_eq!(stats.spilled, 0);
    assert_eq!(
        stats.touched,
        arena.counts[0] + arena.counts[3] + arena.counts[5]
    );
    assert_eq!(stats.reused, 1_000_000 - stats.touched as u64);
}

#[test]
fn a_full_arena_returns_nil_instead_of_growing() {
    let mut image = link("churn-1000000.macho", &["libobjc.dylib", "libSystem.dylib"]);
    // The churn ring keeps about 21 1 KiB objects alive; the two classes that fit
    // them hold only 16 slots, so allocation returns nil instead of growing.
    let arena = Arena::with_counts([8; 7], 64);
    image.objc.as_mut().unwrap().set_arena(arena).unwrap();
    let outcome = run_everywhere(&image, 200_000_000);
    assert_eq!(outcome.exit, 2);
    assert_eq!(outcome.stdout, b"CHURN FULL\n");
    assert_eq!(outcome.memory.live_instances(), 0);
    let stats = outcome.memory.instance_stats().unwrap();
    assert_eq!(stats.exhausted, 1);
    assert!(stats.touched <= arena.slots());
}

struct Taps {
    left: usize,
    frames: Vec<[u8; 32]>,
}
impl Host for Taps {
    fn scene_delegate(&mut self) -> sable::Result<String> {
        Ok("SceneDelegate".into())
    }
    fn present(&mut self, pixels: &[u8]) -> sable::Result<()> {
        // Full hashes for the first and every 1000th frame; a 4-pixel sample otherwise.
        let n = self.frames.len();
        self.frames.push(if n < 3 || n.is_multiple_of(1000) {
            sha256(pixels)
        } else {
            let mut sample = [0; 32];
            for (i, at) in [0, pixels.len() / 3, pixels.len() / 2, pixels.len() - 4]
                .into_iter()
                .enumerate()
            {
                sample[i * 4..i * 4 + 4].copy_from_slice(&pixels[at..at + 4]);
            }
            sample
        });
        Ok(())
    }
    fn wait_event(&mut self) -> sable::Result<Event> {
        if self.left == 0 {
            return Ok(Event::Quit);
        }
        self.left -= 1;
        Ok(Event::TouchBegan {
            x: if self.left.is_multiple_of(2) {
                40.0
            } else {
                350.0
            },
            y: 400.0,
        })
    }
}

/// The SDK-free LLVM build of FirstFrame (scripts/fleet/build-firstframe-llvm.sh)
/// driven for 10,000 taps: every tap allocates and frees its touch and event set.
#[test]
fn firstframe_survives_ten_thousand_taps() {
    const TAPS: usize = 10_000;
    let image = link("FirstFrame-Os-llvm", &UI);
    let drive = |p: &Prepared<'_>, taps: usize| {
        let mut host = Taps {
            left: taps,
            frames: Vec::new(),
        };
        let outcome = p.run_ui(2_000_000_000, &mut host).unwrap();
        (outcome, host.frames)
    };
    let interp = Prepared::new(&image, false).unwrap();
    let (outcome, frames) = drive(&interp, TAPS);
    let (one, _) = drive(&interp, 1);
    assert_eq!(outcome.exit, 0);
    assert_eq!(frames.len(), TAPS + 1);
    // Red first, then alternating blue/green: every frame differs from the last
    // and the two tap colours repeat exactly.
    assert!(frames.windows(2).all(|pair| pair[0] != pair[1]));
    for n in (1000..=TAPS).step_by(1000) {
        assert_eq!(frames[n], frames[2 - n % 2], "frame {n}");
    }
    // The app's own long-lived objects (window, scene, controllers) stay; no tap leaks.
    assert_eq!(outcome.memory.live_instances(), one.memory.live_instances());
    let stats = outcome.memory.instance_stats().unwrap();
    assert_eq!(stats.exhausted, 0);
    assert!(stats.peak < 64, "{stats:?}");
    assert!(stats.reused > 0, "{stats:?}");
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    for native in [false, true] {
        let jit = Prepared::new_with_dispatch(&image, native).unwrap();
        let (o, f) = drive(&jit, TAPS);
        assert_eq!(o, outcome, "dispatch {native}");
        assert_eq!(f, frames, "dispatch {native}");
    }
}
