//  PackageShowcase: an original SwiftPM iOS app for the sable build corpus (MIT).
import Algorithms
import Foundation
import SwiftUI

public enum Planets {
    struct Data: Decodable {
        let greeting: String
        let planets: [String]
    }

    static let data: Data = {
        let url = Bundle.module.url(forResource: "planets", withExtension: "json")!
        return try! JSONDecoder().decode(Data.self, from: Foundation.Data(contentsOf: url))
    }()

    public static var greeting: String { data.greeting }

    public static func rows(columns: Int) -> [[String]] {
        data.planets.chunks(ofCount: columns).map(Array.init)
    }

    /// A colour from the package's own asset catalog.
    public static var leaf: Color { Color("Leaf", bundle: .module) }
}
