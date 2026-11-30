//
//  Item.swift
//  SwiftDataTemplate
//
//  Created by Xcode's iOS App template (Interface: SwiftUI, Storage: SwiftData).
//

import Foundation
import SwiftData

@Model
final class Item {
    var timestamp: Date
    
    init(timestamp: Date) {
        self.timestamp = timestamp
    }
}
