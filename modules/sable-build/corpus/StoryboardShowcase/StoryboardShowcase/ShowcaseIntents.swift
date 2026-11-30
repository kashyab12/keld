//
//  ShowcaseIntents.swift
//  StoryboardShowcase
//
//  App Intents written with the AppIntents macros (schema, computed and
//  deferred properties, union values), so the corpus compiles them.
//

import AppIntents

@available(iOS 18.0, *)
@AppEntity(schema: .photos.album)
struct FruitAlbumEntity {
    static let defaultQuery = FruitAlbumQuery()
    var id: String
    var name: String
    var displayRepresentation: DisplayRepresentation { DisplayRepresentation(title: "\(name)") }
}

@available(iOS 18.0, *)
struct FruitAlbumQuery: EntityQuery {
    func entities(for identifiers: [String]) async throws -> [FruitAlbumEntity] { [] }
}

@available(iOS 18.0, *)
@AppIntent(schema: .photos.openAlbum)
struct OpenFruitAlbumIntent: OpenIntent {
    var target: FruitAlbumEntity
    func perform() async throws -> some IntentResult { .result() }
}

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
