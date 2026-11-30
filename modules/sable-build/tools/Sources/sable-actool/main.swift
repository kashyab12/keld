// sable-actool CATALOG.xcassets --output DIR --deployment-target 17.0 --plist-json FILE
//
// Compiles one asset catalog (sable build merges several into one directory
// first) with AssetKit and writes DIR/Assets.car, the loose app-icon PNGs
// SpringBoard reads, and the Info.plist additions as JSON.
import AssetKit
import Foundation

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data("sable-actool: \(message)\n".utf8))
    exit(1)
}

var catalog: String?
var output: String?
var target = "17.0"
var plistJSON: String?
var args = CommandLine.arguments.dropFirst().makeIterator()
while let a = args.next() {
    switch a {
    case "--output": output = args.next()
    case "--deployment-target": target = args.next() ?? target
    case "--plist-json": plistJSON = args.next()
    default:
        if a.hasPrefix("-") { fail("unknown option \(a)") }
        catalog = a
    }
}
guard let catalog, let output else {
    fail("usage: sable-actool CATALOG --output DIR [--deployment-target V] [--plist-json FILE]")
}

func jsonValue(_ v: Any) -> Any {
    switch v {
    case let d as [String: any Sendable]: return d.mapValues { jsonValue($0) }
    case let d as [String: Any]: return d.mapValues { jsonValue($0) }
    case let a as [any Sendable]: return a.map { jsonValue($0) }
    case let a as [Any]: return a.map { jsonValue($0) }
    default: return v
    }
}

let compiler = XCAssetCompiler(deploymentTarget: target)
do {
    let result = try await compiler.compile(catalog: URL(fileURLWithPath: catalog))
    let out = URL(fileURLWithPath: output)
    try FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)
    try result.carData.write(to: out.appendingPathComponent("Assets.car"))
    var additions: [String: Any] = [:]
    if let icon = result.appIconBundle {
        for file in icon.looseFiles {
            try file.data.write(to: out.appendingPathComponent(file.name))
        }
        additions = jsonValue(icon.infoPlistAdditions) as? [String: Any] ?? [:]
    }
    if let plistJSON {
        let data = try JSONSerialization.data(withJSONObject: additions, options: [.sortedKeys])
        try data.write(to: URL(fileURLWithPath: plistJSON))
    }
} catch {
    fail("\(catalog): \(error)")
}
