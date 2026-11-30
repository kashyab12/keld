//  PackageShowcase: an original SwiftPM iOS app for the sable build corpus (MIT).
import ShowcaseKit
import SwiftUI

@main
struct PackageShowcaseApp: App {
    var body: some Scene {
        WindowGroup {
            ContentView()
        }
    }
}

struct ContentView: View {
    @State private var taps = 0
    private let rows = Planets.rows(columns: 3)

    var body: some View {
        NavigationStack {
            List {
                Section("From a package resource bundle") {
                    Text(Planets.greeting)
                        .foregroundStyle(Planets.leaf)
                }
                Section("Chunked with swift-algorithms") {
                    ForEach(rows.indices, id: \.self) { i in
                        Text(rows[i].joined(separator: " · "))
                    }
                }
                Section {
                    Button("Tapped \(taps) times") { taps += 1 }
                }
            }
            .navigationTitle("Package app")
        }
    }
}
