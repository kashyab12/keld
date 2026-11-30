//
//  ShowcaseIntents.swift
//  StoryboardShowcase
//
//  App Intents written with the AppIntents macros (computed and deferred
//  properties, union values), so the corpus compiles them. (Schema macros
//  need a complete schema entity, which Xcode's metadata export validates.)
//

import AppIntents

@available(iOS 26.0, *)
struct FruitEntity: AppEntity {
    static let typeDisplayRepresentation: TypeDisplayRepresentation = "Fruit"
    static let defaultQuery = FruitQuery()
    var id: String
    @ComputedProperty var shout: String { id.uppercased() }
    @ComputedProperty(title: "Letters") var letters: Int { id.count }
    @DeferredProperty var note: String {
        get async throws { "A fruit called \(id)." }
    }
    var displayRepresentation: DisplayRepresentation { DisplayRepresentation(title: "\(id)") }
}

@available(iOS 26.0, *)
struct FruitQuery: EntityQuery {
    func entities(for identifiers: [String]) async throws -> [FruitEntity] {
        identifiers.map { FruitEntity(id: $0) }
    }
}

@available(iOS 27.0, *)
@UnionValue
enum FruitOrText {
    case fruit(FruitEntity)
    case text(String)
}
