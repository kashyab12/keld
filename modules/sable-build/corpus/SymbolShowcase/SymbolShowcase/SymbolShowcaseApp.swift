//
//  SymbolShowcaseApp.swift
//  SymbolShowcase
//
//  Custom SF Symbols from the asset catalog (.symbolset), drawn by SwiftUI
//  and UIKit at several sizes and weights. Original glyphs.
//

import SwiftUI
import UIKit

@main
struct SymbolShowcaseApp: App {
    var body: some Scene {
        WindowGroup {
            VStack(spacing: 24) {
                Image("custom.star").font(.system(size: 17))
                Image("custom.star").font(.largeTitle)
                Image("custom.star").font(.system(size: 80, weight: .bold)).foregroundStyle(.orange)
                Label("Starred", image: "custom.star").font(.title)
                HStack(spacing: 16) {
                    Image("custom.ring").font(.system(size: 17))
                    Image("custom.ring").font(.system(size: 44, weight: .light))
                    Image("custom.ring").font(.system(size: 60, weight: .heavy)).foregroundStyle(Color("Brand"))
                }
                if let ui = UIImage(named: "custom.star") {
                    Image(uiImage: ui).renderingMode(.template).foregroundStyle(.blue)
                    Text("UIImage \(Int(ui.size.width))x\(Int(ui.size.height)) symbol=\(ui.isSymbolImage ? "yes" : "no")")
                } else {
                    Text("UIImage(named:) = nil")
                }
            }
        }
    }
}
