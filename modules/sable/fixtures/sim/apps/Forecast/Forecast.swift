// Forecast: an original, deliberately broken test app for Sable's agent
// tests. It needs a ForecastServer entry in its Info.plist and stops at
// launch without one, as an app with a missing build setting would. The
// shipped Info.plist leaves it out; adding
//   <key>ForecastServer</key><string>https://example.invalid</string>
// fixes it.
import SwiftUI

@main
struct ForecastApp: App {
    let server: String

    init() {
        guard let s = Bundle.main.object(forInfoDictionaryKey: "ForecastServer") as? String, !s.isEmpty else {
            print("forecast: configuration error: ForecastServer is missing from Info.plist")
            fatalError("ForecastServer is not configured")
        }
        server = s
        print("forecast: launched with server \(s)")
    }

    var body: some Scene {
        WindowGroup { ForecastView(server: server) }
    }
}

struct ForecastView: View {
    let server: String
    @State private var city = ""
    @State private var days = 3

    var body: some View {
        NavigationStack {
            Form {
                Section("City") {
                    TextField("City name", text: $city)
                }
                Section("Days") {
                    Stepper("\(days) days", value: $days, in: 1...10)
                }
                Section("Forecast") {
                    ForEach(0..<days, id: \.self) { d in
                        HStack {
                            Text(city.isEmpty ? "Day \(d + 1)" : "\(city), day \(d + 1)")
                            Spacer()
                            Text("\(18 + (d * 7) % 9)°")
                        }
                    }
                }
                Section { Text("Server: \(server)").font(.footnote).foregroundStyle(.secondary) }
            }
            .navigationTitle("Forecast")
        }
    }
}
