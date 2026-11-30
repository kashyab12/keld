// A sheet whose background is a grid of SF Symbol labels (Zeitgeist's onboarding).
// 12 rows or more made AttributeGraph grow its tables with a sharing
// mach_vm_remap; Sable copied, and SwiftUI aborted ("attribute failed to set an
// initial value"). REPRO_ROWS, REPRO_ACCENT, REPRO_RANDOM vary it.
import SwiftUI
import WidgetKit

@main
struct SymbolGridApp: App {
    var body: some Scene { WindowGroup { RootView() } }
}
let env = ProcessInfo.processInfo.environment
func on(_ k: String) -> Bool { env["REPRO_" + k] != nil }

struct Indicator: View {
    var compact: Bool
    var body: some View {
        let g = Group {
            if !compact { Label("Ready", systemImage: "checkmark.circle") }
            else { Label("Ready", systemImage: "checkmark.circle").labelStyle(.iconOnly) }
        }
        .foregroundStyle(.green)
        .symbolVariant(.fill)
        .symbolRenderingMode(.hierarchical)
        if on("ACCENT") { g.widgetAccentable() } else { g }
    }
}

struct Banner: View {
    var body: some View {
        VStack(spacing: 16) {
            ForEach(0 ..< (Int(env["REPRO_ROWS"] ?? "12") ?? 12), id: \.self) { _ in
                HStack(spacing: 16) {
                    ForEach(0 ..< 6, id: \.self) { i in
                        let c = on("RANDOM") ? Int.random(in: 0 ... 4).isMultiple(of: 3) : i % 3 == 0
                        if c { Indicator(compact: true).fixedSize() } else { Indicator(compact: false).fixedSize() }
                    }
                }
            }
        }
        .opacity(0.5)
    }
}

struct RootView: View {
    var body: some View {
        NavigationStack { Text("root") }
            .sheet(isPresented: .constant(true)) {
                ScrollView { Text("Welcome") }.background { Banner().redacted(reason: .placeholder).ignoresSafeArea() }
            }
    }
}
