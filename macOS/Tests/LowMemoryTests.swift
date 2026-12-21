import Foundation
import XCTest
@testable import OilFindCore

final class LowMemoryTests: XCTestCase {
    private func fixture(_ n: Int = 70_000) -> IndexStore {
        var buffer = ScanBuffer()
        for i in 1...n {
            let name = i.isMultiple(of: 100) ? "项目-\(i).md" : "report-\(i).txt"
            Array(name.utf8).withUnsafeBufferPointer {
                buffer.append(id: UInt32(i), parent: 0, size: UInt32(i), mtime: UInt32(i % 91),
                              flags: 0, depth: 1, kind: 3, name: $0)
            }
        }
        let scan = ScanOutput(buffers: [buffer], count: n+1, homeIndex: .max, elapsed: 0, finishedAt: 1)
        return IndexStore(scan: scan, config: IndexConfig(rootPath: "/"))
    }

    func testPrivatePagesAndGrowth() throws {
        let path = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: path) }
        let original = fixture()
        _ = try original.saveSnapshot(to: path.path)
        XCTAssertGreaterThanOrEqual(original.mappings.count, 8)
        let s = try XCTUnwrap(IndexStore.load(from: path.path))
        XCTAssertEqual(s.name(100), "项目-100.md")
        let before = try Data(contentsOf: path)
        s.write {
            s.buildHash()
            _ = s.remove(1)
            for i in 1...20_000 {
                let bytes = Array("新增条目-\(i)-more-bytes.txt".utf8)
                _ = bytes.withUnsafeBufferPointer { s.insert(parent: 0, name: $0, attrs: EntryAttrs(type: 0, size: 123, mtime: 456)) }
            }
            s.version += 1
        }
        XCTAssertEqual(try Data(contentsOf: path), before)
        XCTAssertEqual(original.name(1), "report-1.txt")
        XCTAssertTrue(original.isLive(1))
        XCTAssertEqual(s.name(90_000), "新增条目-20000-more-bytes.txt")
        let saved = try s.saveSnapshot(to: path.path)
        XCTAssertEqual(saved, 1)
        let reloaded = try XCTUnwrap(IndexStore.load(from: path.path))
        XCTAssertFalse(reloaded.isLive(1))
        XCTAssertEqual(reloaded.count, 90_001)
        XCTAssertEqual(reloaded.path(90_000), s.path(90_000))
        XCTAssertEqual(reloaded.size(90_000), 123)
        XCTAssertEqual(original.path(70_000), "/项目-70000.md")
        XCTAssertEqual(s.name(100), "项目-100.md")
    }

    func testLegacyLayoutAndTruncation() throws {
        let path = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: path) }
        try fixture().save(to: path.path)
        var legacy = try Data(contentsOf: path)
        legacy[8] = 3
        legacy.removeSubrange(257..<260)
        try legacy.write(to: path, options: .atomic)
        let s = try XCTUnwrap(IndexStore.load(from: path.path))
        XCTAssertTrue(s.needsAlignment)
        XCTAssertEqual(s.path(12345), "/report-12345.txt")
        _ = try s.saveSnapshot(to: path.path)
        let aligned = try XCTUnwrap(IndexStore.load(from: path.path))
        XCTAssertFalse(aligned.needsAlignment)
        XCTAssertEqual(aligned.name(12345), s.name(12345))
        try legacy.dropLast().write(to: path, options: .atomic)
        XCTAssertNil(IndexStore.load(from: path.path))
        XCTAssertEqual(aligned.name(12345), "report-12345.txt")
    }

    func testSameOrderingAndTotals() throws {
        let a = fixture(220_000), b = fixture(5_000)
        let sources = [a,b].enumerated().map { SearchSource(id: String($0.offset), displayName: "test", isOnline: true, store: $0.element) }
        for (text, sort, limit) in [("report", SortKey.relevance, 200), ("ext:txt", .modified, 5000),
                                     ("项目", .name, 99), ("report-2", .size, 23), ("missing", .modified, 200)] {
            let query = Query.parse(text)
            var options = SearchOptions(sort: sort)
            let reference = try XCTUnwrap(MultiSearcher.search(query, options: options, in: sources))
            options.pageLimit = limit
            let page = try XCTUnwrap(MultiSearcher.search(query, options: options, in: sources))
            XCTAssertEqual(page.total, reference.total)
            XCTAssertEqual(page.items.map(\.entryID), reference.items.prefix(limit).map(\.entryID))
            XCTAssertEqual(page.items.map(\.sourceIndex), reference.items.prefix(limit).map(\.sourceIndex))
            XCTAssertNil(MultiSearcher.search(query, options: options, in: sources, isCancelled: { true }))
        }
    }
}
