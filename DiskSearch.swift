import AppKit
import CryptoKit
import Foundation
import OilFindCore

let diskScopeSettings = [
    ("diskSystem", "系统目录"), ("diskLibrary", "应用数据（Library）"),
    ("diskDependencies", "开发依赖目录"), ("diskPackages", "应用包内部文件"),
    ("diskExternal", "已连接的本地磁盘")
]

struct DiskSearchEntry {
    let path: String
    let name: String
    let kind: UInt8
    let modified: Date
}
struct DiskSearchPage {
    let entries: [DiskSearchEntry]
    let total: Int
    let milliseconds: Double
}

// Only the displayed rows become Swift URL/String objects; the index stays in the upstream compact store.
func searchDiskSources(_ text: String, sources: [OilFindCore.SearchSource], kind: UInt8? = nil,
                       modifiedFirst: Bool = false, limit: Int = 200, extraExtensions: Set<String> = [], exactName: String? = nil,
                       cancelled: () -> Bool = { false }) -> DiskSearchPage? {
    var source = exactName == nil ? text : "regex:^$"
    if source.isEmpty, let kind, (1...8).contains(kind), extraExtensions.isEmpty {
        source = "kind:" + OilFindCore.Query.kindNames[Int(kind) - 1]
    }
    if let kind, !extraExtensions.isEmpty, (1...8).contains(kind) {
        source += " kind:" + OilFindCore.Query.kindNames[Int(kind) - 1] + " | ext:" + extraExtensions.sorted().joined(separator: ";")
    }
    var query = OilFindCore.Query.parse(source)
    if let exactName {
        let regex = try! NSRegularExpression(pattern: "^" + NSRegularExpression.escapedPattern(for: exactName) + "$", options: .caseInsensitive)
        query.clauses[0].alternatives[0].matcher = .regex(regex, onPath: false)
    }
    var options = OilFindCore.SearchOptions(sort: modifiedFirst ? .modified : .relevance, kind: extraExtensions.isEmpty ? kind : nil)
    options.pageLimit = limit
    var selected: [(OilFindCore.IndexStore, UInt32)] = []
    let total: Int, milliseconds: Double
    if sources.count == 1 {
        // A single source needs no version-sensitive cross-volume merge.
        let store = sources[0].store
        guard let result = OilFindCore.Searcher.search(query, options: options, in: store, isCancelled: cancelled) else { return nil }
        selected = result.items.prefix(limit).map { (store, $0) }
        total = result.total; milliseconds = result.elapsedMs
    } else {
        var result: OilFindCore.MultiSearchResult?
        for _ in 0..<3 {
            if cancelled() { return nil }
            result = OilFindCore.MultiSearcher.search(query, options: options, in: sources, isCancelled: cancelled)
            if result != nil { break }
        }
        guard let result else { return nil }
        selected = result.items.prefix(limit).map { (sources[$0.sourceIndex].store, $0.entryID) }
        total = result.total; milliseconds = result.elapsedMs
    }
    var entries: [DiskSearchEntry] = []
    for (store, id) in selected {
        if cancelled() { return nil }
        store.read {
            guard store.isLive(id) else { return }
            entries.append(DiskSearchEntry(path: store.path(id), name: store.name(id),
                                           kind: store.kind[Int(id)], modified: store.modified(id)))
        }
    }
    return DiskSearchPage(entries: entries, total: total, milliseconds: milliseconds)
}

final class DiskSearchIndex {
    private struct Source {
        let id: String
        let name: String
        let config: OilFindCore.IndexConfig
        let manager: OilFindCore.IndexManager
    }
    private let defaults: UserDefaults
    private let cacheDirectory: URL
    private let testRoots: [URL]?
    private var sourcesByID: [String: Source] = [:]
    private var observers: [NSObjectProtocol] = []
    private var timer: Timer?
    private var active = false
    var onChange: (([OilFindCore.SearchSource], String) -> Void)?
    var onProgress: ((String) -> Void)?
    var count = 0
    var coverageText = "尚未完成扫描"
    var isReady: Bool { !sourcesByID.isEmpty && sourcesByID.values.allSatisfy { $0.manager.state == .ready && !$0.manager.isRescanning } }
    var sources: [OilFindCore.SearchSource] {
        sourcesByID.values.sorted { $0.id < $1.id }.compactMap { source in
            guard let store = source.manager.store else { return nil }
            return OilFindCore.SearchSource(id: source.id, displayName: source.name, isOnline: true, store: store)
        }
    }
    init(defaults: UserDefaults = .standard, cacheDirectory: URL? = nil, testRoots: [URL]? = nil) {
        self.defaults = defaults
        self.cacheDirectory = cacheDirectory ?? FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Library/Application Support/com.tang.miaosou/disk-index")
        self.testRoots = testRoots
    }
    private func enabled(_ key: String) -> Bool { defaults.object(forKey: key) as? Bool ?? true }
    private func config(for root: URL) -> OilFindCore.IndexConfig {
        var config = testRoots == nil ? OilFindCore.IndexConfig.standard() : OilFindCore.IndexConfig(rootPath: root.path)
        config.rootPath = root.path
        if root.path.hasPrefix("/Volumes/") { config.excludedPaths.removeAll { $0 == "/Volumes" } }
        config.indexSystemDirs = enabled("diskSystem")
        config.indexUserLibrary = enabled("diskLibrary")
        config.indexDependencyDirs = enabled("diskDependencies")
        config.indexPackageContents = enabled("diskPackages")
        config.userExcludedPaths = [cacheDirectory.path]
        return config
    }
    private func desiredRoots() -> [(id: String, name: String, url: URL, uuid: String?)] {
        if let testRoots { return testRoots.map { ($0.path, $0.lastPathComponent, $0, nil) } }
        var roots: [(String, String, URL, String?)] = [("startup", "本机启动盘", URL(fileURLWithPath: "/"), nil)]
        if enabled("diskExternal") {
            let keys: Set<URLResourceKey> = [.volumeIsLocalKey, .volumeUUIDStringKey, .volumeNameKey]
            let bootUUID = try? URL(fileURLWithPath: "/").resourceValues(forKeys: keys).volumeUUIDString
            var seen = Set<String>()
            for url in FileManager.default.mountedVolumeURLs(includingResourceValuesForKeys: Array(keys), options: []) ?? [] {
                guard url.path.hasPrefix("/Volumes/"), let values = try? url.resourceValues(forKeys: keys),
                      values.volumeIsLocal == true, let uuid = values.volumeUUIDString, uuid != bootUUID,
                      seen.insert(uuid).inserted else { continue }
                roots.append((uuid, values.volumeName ?? url.lastPathComponent, url, uuid))
            }
        }
        return roots
    }
    func start() {
        guard !active else { return }
        active = true
        do { try FileManager.default.createDirectory(at: cacheDirectory, withIntermediateDirectories: true) }
        catch { onProgress?("索引缓存目录无法创建，本次仍尝试搜索") }
        reconcileVolumes()
        if testRoots == nil {
            for name in [NSWorkspace.didMountNotification, NSWorkspace.didUnmountNotification, NSWorkspace.didRenameVolumeNotification] {
                observers.append(NSWorkspace.shared.notificationCenter.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in self?.reconcileVolumes() })
            }
        }
    }
    private func trackProgress(_ scanning: Bool) {
        guard scanning else { timer?.invalidate(); timer = nil; return }
        guard timer == nil else { return }
        timer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in
            self?.updateState(changed: false)
        }
        timer?.tolerance = 0.2
    }
    private func reconcileVolumes() {
        guard active else { return }
        let roots = desiredRoots(), desired = Set(roots.map(\.id))
        for id in Array(sourcesByID.keys) where !desired.contains(id) {
            if let source = sourcesByID.removeValue(forKey: id) { source.manager.stop() }
        }
        for root in roots {
            if let current = sourcesByID[root.id], current.config.rootPath == root.url.path { continue }
            sourcesByID.removeValue(forKey: root.id)?.manager.stop()
            let config = config(for: root.url)
            let filename = SHA256.hash(data: Data(root.id.utf8)).map { String(format: "%02x", $0) }.joined() + ".index"
            let manager = OilFindCore.IndexManager(config: config, dbURL: cacheDirectory.appendingPathComponent(filename), volumeUUID: root.uuid, settingsDefaults: nil)
            sourcesByID[root.id] = Source(id: root.id, name: root.name, config: config, manager: manager)
            manager.onStateChange = { [weak self] _ in self?.updateState(changed: true) }
            manager.onIndexChange = { [weak self] in self?.updateState(changed: true) }
            manager.start()
        }
        updateState(changed: true)
    }
    private func updateState(changed: Bool) {
        guard active else { return }
        var coverage = OilFindCore.CoverageStats()
        var count = 0, progress = 0
        var lines: [String] = []
        for source in sourcesByID.values.sorted(by: { $0.id < $1.id }) {
            let manager = source.manager
            if let store = manager.store {
                store.read { count += store.liveCount; coverage.merge(store.coverage) }
            }
            if manager.state == .scanning { progress += manager.scannedCount }
            let state = manager.state == .idle ? "无法读取" : (manager.state == .ready && !manager.isRescanning ? "已就绪" : "扫描中")
            lines.append("\(source.name)：\(state)")
        }
        self.count = count
        let names: [OilFindCore.CoverageReason: String] = [.noAccess: "无权限", .dependency: "依赖目录未开启", .packages: "应用内部未开启", .library: "应用数据未开启", .system: "系统目录未开启", .userExcluded: "索引自身缓存", .fileType: "文件类型排除", .cloud: "云端未下载", .volumes: "其他挂载卷"]
        for reason in OilFindCore.CoverageReason.allCases where reason != .volumes {
            let bucket = coverage[reason]
            if bucket.count > 0 {
                lines.append("\(names[reason] ?? reason.rawValue)：\(bucket.count) 处入口" + (bucket.examples.isEmpty ? "" : "\n  " + bucket.examples.joined(separator: "\n  ")))
            }
        }
        lines.append("固定跳过：虚拟设备、重复挂载路径、系统临时目录与缓存、废纸篓及索引自身缓存；不跟随符号链接。统计为入口数，不代表其内部文件数量。")
        coverageText = lines.joined(separator: "\n")
        let blocked = coverage[.noAccess].count, cloud = coverage[.cloud].count
        let unavailable = sourcesByID.values.filter { $0.manager.state == .idle }.count
        let scanning = sourcesByID.values.contains { $0.manager.state == .scanning || $0.manager.state == .loading || $0.manager.isRescanning }
        trackProgress(scanning)
        let status = scanning ? "正在扫描全盘 · 已读取 \(max(count, progress)) 项" : "全盘索引 \(count) 项 · \(sourcesByID.count) 个磁盘"
        let note = status + (blocked > 0 ? " · \(blocked) 处无权限" : "") + (cloud > 0 ? " · \(cloud) 处仅在云端" : "") + (unavailable > 0 ? " · \(unavailable) 个来源无法读取" : "")
        if changed { onChange?(sources, note) } else { onProgress?(note) }
    }
    func refresh() { for source in sourcesByID.values { source.manager.rescan() }; updateState(changed: false) }
    func saveNow() { for source in sourcesByID.values { source.manager.saveNow() } }
    func stop() {
        active = false; timer?.invalidate(); timer = nil
        for observer in observers { NSWorkspace.shared.notificationCenter.removeObserver(observer) }
        observers.removeAll()
        for source in sourcesByID.values { source.manager.onStateChange = nil; source.manager.onIndexChange = nil; source.manager.stop() }
        sourcesByID.removeAll()
    }
}

func runDiskSelfCheck() throws {
    let fm = FileManager.default
    let scratch = fm.temporaryDirectory.appendingPathComponent("miaosou-disk-test-\(UUID().uuidString)")
    try fm.createDirectory(at: scratch, withIntermediateDirectories: true)
    let raw = realpath(scratch.path, nil)!
    let base = URL(fileURLWithPath: String(cString: raw)); free(raw)
    let suite = "com.tang.miaosou.disk-test.\(UUID().uuidString)"
    let defaults = UserDefaults(suiteName: suite)!
    defer { defaults.removePersistentDomain(forName: suite); try? fm.removeItem(at: base) }
    let first = base.appendingPathComponent("disk-a"), second = base.appendingPathComponent("disk-b")
    try fm.createDirectory(at: first, withIntermediateDirectories: true)
    try fm.createDirectory(at: second, withIntermediateDirectories: true)
    let deep = first.appendingPathComponent("a/b/c/d/e/f/g/h/i/j/k/l/cad-skill-creator")
    try fm.createDirectory(at: deep, withIntermediateDirectories: true)
    let skill = deep.appendingPathComponent("SKILL.md")
    try Data("test".utf8).write(to: skill)
    for path in [".hidden/needle.txt", "node_modules/test/needle.txt", "Example.app/Contents/needle.txt", "Library/Application Support/test/needle.txt"] {
        let url = first.appendingPathComponent(path)
        try fm.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try Data("fixture".utf8).write(to: url)
    }
    try Data().write(to: second.appendingPathComponent("needle.txt"))
    for name in ["Report A.md", "report a.md.backup", "config.plist", "events.jsonl", "engine.mjs", "capture.log", "install.pkg", "a\"b.txt"] {
        try Data().write(to: second.appendingPathComponent(name))
    }
    for i in 0..<200 { try Data().write(to: first.appendingPathComponent("sibling-\(i).txt")) }
    try fm.createSymbolicLink(at: first.appendingPathComponent("loop"), withDestinationURL: first)
    let cache = base.appendingPathComponent("index")
    let index = DiskSearchIndex(defaults: defaults, cacheDirectory: cache, testRoots: [first, second])
    func waitFor(_ name: String, _ test: () -> Bool) {
        let deadline = Date().addingTimeInterval(25)
        while !test() && Date() < deadline { RunLoop.current.run(until: Date().addingTimeInterval(0.05)) }
        precondition(test(), name)
    }
    func matches(_ text: String, _ index: DiskSearchIndex, kind: UInt8? = nil) -> [String] {
        searchDiskSources(text, sources: index.sources, kind: kind, limit: 1000)?.entries.map(\.path) ?? []
    }
    index.start(); waitFor("initial multi-root scan", { index.isReady })
    precondition(matches("sibling-", index).count == 200)
    precondition(searchDiskSources("", sources: index.sources, exactName: "report a.md")?.entries.map(\.name) == ["Report A.md"])
    precondition(searchDiskSources("", sources: index.sources, exactName: "a\"b.txt")?.entries.map(\.name) == ["a\"b.txt"])
    precondition(searchDiskSources("config", sources: index.sources, kind: 7, extraExtensions: ["jsonl"])?.entries.map(\.name) == ["config.plist"])
    precondition(searchDiskSources("events", sources: index.sources, kind: 7, extraExtensions: ["jsonl"])?.entries.map(\.name) == ["events.jsonl"])
    precondition(searchDiskSources("", sources: index.sources, kind: 1, modifiedFirst: true)?.total ?? 0 > 0)
    precondition(matches("needle", index).count == 5, "hidden, dependencies, package, Library and second source")
    precondition(matches("cad-skill-creator/SKILL.md", index) == [skill.path])
    precondition(matches("cad-skill-creator", index, kind: 1) == [deep.path])
    precondition(searchDiskSources("needle", sources: index.sources, cancelled: { true }) == nil)
    let created = deep.appendingPathComponent("新增文件.txt"), moved = deep.appendingPathComponent("改名文件.txt")
    try Data().write(to: created)
    waitFor("deep live creation", { matches("新增文件", index).contains(created.path) })
    try fm.moveItem(at: created, to: moved)
    waitFor("deep live rename", { matches("改名文件", index).contains(moved.path) && matches("新增文件", index).isEmpty })
    try fm.removeItem(at: moved)
    waitFor("deep live delete", { matches("改名文件", index).isEmpty })
    index.saveNow(); index.stop()
    let offline = deep.appendingPathComponent("离线新增.txt")
    try Data().write(to: offline)
    let restarted = DiskSearchIndex(defaults: defaults, cacheDirectory: cache, testRoots: [first, second])
    restarted.start()
    waitFor("cached restart and offline replay", { restarted.isReady && matches("离线新增", restarted).contains(offline.path) })
    restarted.stop()
    defaults.set(false, forKey: "diskDependencies"); defaults.set(false, forKey: "diskPackages")
    let filtered = DiskSearchIndex(defaults: defaults, cacheDirectory: cache, testRoots: [first, second])
    filtered.start(); waitFor("config fingerprint invalidates cache", { filtered.isReady })
    precondition(matches("needle", filtered).count == 3)
    precondition(filtered.coverageText.contains("依赖目录未开启") && filtered.coverageText.contains("应用内部未开启"))
    filtered.stop()
    print("PASS: Oil Find core, multiple roots, all depths, sibling completeness, hidden/Library/package/dependency files, cancellation, cache replay, live create/rename/delete and settings coverage")
}

func runWholeDiskCheck() throws {
    let temporary = FileManager.default.temporaryDirectory.appendingPathComponent("miaosou-full-check-" + UUID().uuidString)
    let index = DiskSearchIndex(cacheDirectory: temporary)
    defer { try? FileManager.default.removeItem(at: temporary) }
    let started = Date()
    index.start()
    defer { index.stop() }
    let deadline = Date().addingTimeInterval(240)
    while !index.isReady && Date() < deadline { RunLoop.current.run(until: Date().addingTimeInterval(0.1)) }
    guard index.isReady else { throw NSError(domain: "Miaosou", code: 1, userInfo: [NSLocalizedDescriptionKey: "Full-disk scan not ready within 240s: " + index.coverageText]) }
    let queries = ["Applications", "Library", "System"]
    var checks: [[String: Any]] = []
    for query in queries {
        guard let result = searchDiskSources(query, sources: index.sources) else {
            throw NSError(domain: "Miaosou", code: 2, userInfo: [NSLocalizedDescriptionKey: "Query invalidated repeatedly: " + query])
        }
        precondition(result.total > 0, "Expected real whole-disk query: " + query)
        checks.append(["query": query, "total": result.total, "milliseconds": result.milliseconds, "paths": result.entries.map(\.path)])
    }
    index.saveNow()
    let data: [String: Any] = ["indexed": index.count, "readySeconds": Date().timeIntervalSince(started), "sources": index.sources.map(\.displayName), "coverage": index.coverageText, "checks": checks]
    print(String(decoding: try JSONSerialization.data(withJSONObject: data, options: [.prettyPrinted, .sortedKeys]), as: UTF8.self))
}
