import AppKit
import ApplicationServices
import Carbon.HIToolbox
import CoreGraphics
import CoreServices
import Foundation
import QuickLookUI
import SQLite3
import OilFindCore

// Query parser and pinyin table adapted from Oil Find (MIT); see THIRD_PARTY_NOTICES.txt.
fileprivate struct Query {
    fileprivate var clauses: [Clause]
    fileprivate var raw: String
    fileprivate var diagnostics: [QueryDiagnostic] = []
    fileprivate var isEmpty: Bool { clauses.isEmpty }
    fileprivate var isTimeDependent: Bool {
        clauses.contains { clause in
            clause.alternatives.contains { atom in
                if case .modified = atom.matcher { return true }
                return false
            }
        }
    }
    fileprivate static func normalizePaste(_ text: String) -> String {
        var source = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if source.hasPrefix("["), let link = source.range(of: "]("), source.hasSuffix(")") {
            source = String(source[link.upperBound..<source.index(before: source.endIndex)])
        }
        if source.range(of: #"^["'].*["']:\d+(?::\d+)?$"#, options: .regularExpression) != nil {
            source = source.replacingOccurrences(of: #":\d+(?::\d+)?$"#, with: "", options: .regularExpression)
        }
        if source.count > 1, let first = source.first, let last = source.last,
           (first == "\"" && last == "\"") || (first == "'" && last == "'") || (first == "<" && last == ">"),
           source.contains("/") || source.contains("\\") || source.contains("%") || source.contains("~") {
            source = String(source.dropFirst().dropLast())
        }
        if source.hasPrefix("$HOME/") { source = NSHomeDirectory() + source.dropFirst(5) }
        if source.hasPrefix("${HOME}/") { source = NSHomeDirectory() + source.dropFirst(7) }
        // Literal existing paths win: a real %20 or :12 in a filename must survive.
        let literal = (source as NSString).expandingTildeInPath
        if literal.hasPrefix("/"), FileManager.default.fileExists(atPath: literal) { return literal }
        // Regex escapes and quoted regex groups belong to the query parser, not shell paths.
        if !source.hasPrefix("/"), !source.lowercased().hasPrefix("file:/"),
           text.range(of: #"(^|\s|")!?regex:"#, options: .regularExpression) != nil {
            return text.trimmingCharacters(in: .whitespacesAndNewlines)
        }
        if source.lowercased().hasPrefix("http://") || source.lowercased().hasPrefix("https://") { return source }
        if source.lowercased().hasPrefix("file%3a") { source = source.removingPercentEncoding ?? source }
        let lower = source.lowercased()
        if lower.hasPrefix("file:/") {
            guard let url = URLComponents(string: source),
                  url.host == nil || url.host == "" || url.host?.lowercased() == "localhost",
                  url.user == nil, url.password == nil, url.port == nil else { return source }
            source = url.percentEncodedPath.removingPercentEncoding ?? url.path
        } else if lower.hasPrefix("vscode://file/") || lower.hasPrefix("cursor://file/") {
            guard let url = URLComponents(string: source) else { return source }
            source = url.percentEncodedPath.removingPercentEncoding ?? url.path
        } else {
            source = source.removingPercentEncoding ?? source
        }
        if source.range(of: #"^/[A-Za-z]:/"#, options: .regularExpression) != nil { source.removeFirst() }
        let windows = source.range(of: #"^[A-Za-z]:[\\/]|^\\\\"#, options: .regularExpression) != nil ||
            (!source.contains("/") && !source.contains(":") && source.range(of: #"\\[A-Za-z0-9]"#, options: .regularExpression) != nil)
        if windows {
            source = source.replacingOccurrences(of: "\\", with: "/")
            if source.count > 2, source[source.index(after: source.startIndex)] == ":" { source = String(source.dropFirst(2)) }
        } else {
            let escapable: Set<Character> = [" ", "(", ")", "'", "\"", "&", ";", "[", "]", "#", "?", "\\"]
            var unescaped = "", cursor = source.startIndex
            while cursor < source.endIndex {
                let next = source.index(after: cursor)
                if source[cursor] == "\\", next < source.endIndex, escapable.contains(source[next]) {
                    unescaped.append(source[next]); cursor = source.index(after: next)
                } else { unescaped.append(source[cursor]); cursor = next }
            }
            source = unescaped
        }
        let expanded = (source as NSString).expandingTildeInPath
        if expanded.hasPrefix("/"), FileManager.default.fileExists(atPath: expanded) { return expanded }
        if source.contains("/") {
            source = source.replacingOccurrences(of: #":\d+(?::\d+)?$|#L\d+(?:C\d+)?$"#, with: "", options: .regularExpression)
        }
        while source.hasPrefix("./") || source.hasPrefix("../") {
            source = String(source.dropFirst(source.hasPrefix("../") ? 3 : 2))
        }
        return source.precomposedStringWithCanonicalMapping
    }
    fileprivate static let kindNames = ["folder", "app", "doc", "image", "video", "audio", "code", "archive"]
    fileprivate static func kindValue(_ value: String) -> UInt8? {
        if let i = kindNames.firstIndex(of: value.lowercased()) { return UInt8(i + 1) }
        if let n = UInt8(value), n <= 8 { return n }
        return nil
    }
    fileprivate static func parse(_ text: String, now: Date = Date(), home: String = NSHomeDirectory(),
                             editingRange: NSRange? = nil, isComposing: Bool = false,
                             pathExists: ((String) -> Bool)? = nil) -> Query {
        let source = normalizePaste(text).precomposedStringWithCanonicalMapping
        var clauses: [Clause] = [], alts: [Atom] = [], diagnostics: [QueryDiagnostic] = []
        func flushClause() {
            guard !alts.isEmpty else { return }
            if alts.count == 1, !alts[0].negated {
                let needle: [UInt8], filter: Matcher
                switch alts[0].matcher {
                case .fileName(let n): needle = n; filter = .filesOnly
                case .folderName(let n): needle = n; filter = .foldersOnly
                default: clauses.append(Clause(alternatives: alts)); alts = []; return
                }
                clauses.append(Clause(alternatives: [Atom(negated: false, matcher: filter)]))
                clauses.append(Clause(alternatives: [Atom(negated: false, matcher: .name(needle: needle, caseSensitive: false))]))
            } else { clauses.append(Clause(alternatives: alts)) }
            alts = []
        }
        let possiblePath = source.contains("/") && source.contains(where: { $0.isWhitespace })
        var wholePath = false
        if possiblePath {
            let expanded = source.hasPrefix("~") ? home + source.dropFirst() : source
            let absolute = expanded.hasPrefix("/") ? expanded : FileManager.default.currentDirectoryPath + "/" + expanded
            if let pathExists { wholePath = pathExists(absolute) }
            else { var info = stat(); wholePath = absolute.withCString { stat($0, &info) == 0 } }
        }
        func tokenize(_ input: String) -> [(body: String, range: NSRange)] {
            var result: [(body: String, range: NSRange)] = []
            var token = "", quoted = false, start: String.Index?
            func flush(_ end: String.Index) {
                if let begin = start, !token.isEmpty { result.append((token, NSRange(begin..<end, in: input))) }
                token = ""; start = nil
            }
            for i in input.indices {
                let c = input[i]
                if c == "\"" { if start == nil { start = i }; quoted.toggle(); continue }
                if !quoted && (c.isWhitespace || c == "|") {
                    flush(i)
                    if c == "|" { result.append(("|", NSRange(i..<input.index(after: i), in: input))) }
                } else { if start == nil { start = i }; token.append(c) }
            }
            flush(input.endIndex)
            return result
        }
        let tokens = wholePath ? [(body: source, range: NSRange(location: 0, length: source.utf16.count))] : tokenize(source)
        let originalTokens = tokenize(text)
        var originalCursor = 0
        for i in tokens.indices {
            let t = tokens[i]
            if t.body == "|" { continue }
            var body = t.body, neg = false
            if body.first == "!" { neg = true; body.removeFirst() }
            if !body.isEmpty {
                var originalRange = t.range
                if let colon = body.firstIndex(of: ":") {
                    let key = body[..<colon].lowercased() + ":"
                    if let ordinal = originalTokens.indices.dropFirst(originalCursor).first(where: {
                        let original = originalTokens[$0].body.hasPrefix("!") ? String(originalTokens[$0].body.dropFirst()) : originalTokens[$0].body
                        return normalizePaste(original).lowercased().hasPrefix(key)
                    }) { originalRange = originalTokens[ordinal].range; originalCursor = ordinal + 1 }
                }
                var diagnostic: QueryDiagnostic?
                let matcher = wholePath ? Matcher.path(components: pathComponents(body.lowercased(), home: home)) : parseMatcher(body, now: now, home: home, diagnostic: &diagnostic)
                if var d = diagnostic {
                    d.range = originalRange
                    let editing = editingRange.map { $0.location >= originalRange.location && $0.location <= NSMaxRange(originalRange) } ?? false
                    if !isComposing && !editing { diagnostics.append(d) }
                } else {
                    let ordinary = !body.contains(":") && !body.contains("/") && !body.hasPrefix("~") && !body.contains("*") && !body.contains("?")
                    alts.append(Atom(negated: neg, matcher: matcher, excludesAncestors: neg && ordinary))
                }
            }
            if i + 1 == tokens.count || tokens[i + 1].body != "|" { flushClause() }
        }
        flushClause()
        // A query made only of invalid values must not fall back to the recent-files list.
        if !diagnostics.isEmpty || (clauses.isEmpty && tokens.contains(where: { $0.body != "|" })) {
            clauses = [Clause(alternatives: [Atom(negated: false, matcher: .name(needle: Array(source.lowercased().utf8), caseSensitive: false))])]
        }
        return Query(clauses: clauses, raw: source, diagnostics: diagnostics)
    }
}
fileprivate struct Clause { fileprivate var alternatives: [Atom] }
fileprivate struct Atom {
    fileprivate var negated: Bool; fileprivate var matcher: Matcher
    fileprivate var excludesAncestors: Bool = false
}
fileprivate struct QueryDiagnostic: Equatable {
    fileprivate enum Kind: String { case regex, kind, size, date }
    fileprivate var kind: Kind
    fileprivate var value: String = ""
    fileprivate var range: NSRange = NSRange(location: 0, length: 0)
    fileprivate init(kind: Kind, value: String = "", range: NSRange = NSRange(location: 0, length: 0)) {
        self.kind = kind; self.value = value; self.range = range
    }
}
fileprivate enum Matcher {
    case name(needle: [UInt8], caseSensitive: Bool)
    case path(components: [[UInt8]])
    case glob(NSRegularExpression, onPath: Bool)
    case regex(NSRegularExpression, onPath: Bool)
    case ext(Set<UInt64>)
    case kind(UInt8)
    case filesOnly
    case foldersOnly
    case fileName([UInt8])
    case folderName([UInt8])
    case size(ClosedRange<UInt64>)
    case modified(ClosedRange<UInt32>)
}
private func extKey(_ s: String) -> UInt64? {
    let b = Array(s.lowercased().utf8); guard (1...8).contains(b.count), b.allSatisfy({ $0 < 128 }) else { return nil }
    return b.reduce(0) { ($0 << 8) | UInt64($1) }
}
private func parseMatcher(_ body: String, now: Date, home: String, diagnostic: inout QueryDiagnostic?) -> Matcher {
    let lower = body.lowercased()
    if let colon = body.firstIndex(of: ":") {
        let key = body[..<colon].lowercased(), value = String(body[body.index(after: colon)...])
        switch key {
        case "ext":
            let parts = value.split(separator: ";").compactMap { extKey(String($0)) }
            if !parts.isEmpty { return .ext(Set(parts)) }
            diagnostic = QueryDiagnostic(kind: .kind, value: "ext")
        case "kind":
            if let i = Query.kindNames.firstIndex(of: value.lowercased()) { return .kind(UInt8(i + 1)) }
            diagnostic = QueryDiagnostic(kind: .kind)
        case "file": return value.isEmpty ? .filesOnly : .fileName(Array(value.lowercased().utf8))
        case "folder": return value.isEmpty ? .foldersOnly : .folderName(Array(value.lowercased().utf8))
        case "size": if let range = parseSize(value) { return .size(range) }; diagnostic = QueryDiagnostic(kind: .size)
        case "dm": if let range = parseDate(value, now: now) { return .modified(range) }; diagnostic = QueryDiagnostic(kind: .date)
        case "path": return .path(components: pathComponents(value.lowercased(), home: home))
        case "case": return .name(needle: Array(value.utf8), caseSensitive: true)
        case "regex":
            do { return .regex(try NSRegularExpression(pattern: value), onPath: value.contains("/")) }
            catch { diagnostic = QueryDiagnostic(kind: .regex, value: value) }
        default: return .name(needle: Array(lower.utf8), caseSensitive: false)
        }
        return .name(needle: Array(lower.utf8), caseSensitive: false)
    }
    let folded = lower
    if folded.contains("*") || folded.contains("?") {
        let pattern = "^" + NSRegularExpression.escapedPattern(for: folded)
            .replacingOccurrences(of: "\\*", with: ".*").replacingOccurrences(of: "\\?", with: ".") + "$"
        return .glob(try! NSRegularExpression(pattern: pattern, options: [.caseInsensitive]), onPath: folded.contains("/"))
    }
    if folded.contains("/") || folded.hasPrefix("~") { return .path(components: pathComponents(folded, home: home)) }
    return .name(needle: Array(folded.utf8), caseSensitive: false)
}
private func pathComponents(_ s: String, home: String) -> [[UInt8]] {
    let expanded = s.hasPrefix("~") ? home.lowercased() + s.dropFirst() : s
    return expanded.split(separator: "/", omittingEmptySubsequences: false).map { Array($0.utf8) }
}
private func parseBytes(_ s: String) -> UInt64? {
    let t = s.lowercased()
    let suffixes: [(String, UInt64)] = [("gb", 1_000_000_000), ("mb", 1_000_000), ("kb", 1_000), ("b", 1)]
    let suffix = suffixes.first { t.hasSuffix($0.0) }
    let number = suffix == nil ? t : String(t.dropLast(suffix!.0.count))
    guard let d = Double(number), d >= 0, d.isFinite else { return nil }
    let value = d * Double(suffix?.1 ?? 1)
    // Double(UInt64.max) rounds up to 2^64, so a strict comparison rejects
    // the first representable value that cannot fit in UInt64.
    guard value.isFinite, value >= 0, value < Double(UInt64.max) else { return nil }
    return UInt64(exactly: value.rounded(.towardZero))
}
private func parseSize(_ s: String) -> ClosedRange<UInt64>? {
    if s.hasPrefix(">"), let n = parseBytes(String(s.dropFirst())) {
        let (lower, overflow) = n.addingReportingOverflow(1)
        guard !overflow else { return nil }
        return checkedRange(lower, UInt64.max)
    }
    if s.hasPrefix("<"), let n = parseBytes(String(s.dropFirst())) {
        let (upper, overflow) = n.subtractingReportingOverflow(1)
        guard !overflow else { return nil }
        return checkedRange(0, upper)
    }
    if let r = s.range(of: ".."), let a = parseBytes(String(s[..<r.lowerBound])), let b = parseBytes(String(s[r.upperBound...])) {
        return checkedRange(a, b)
    }
    if let n = parseBytes(s) { return checkedRange(n, n) }
    return nil
}
private func checkedRange<T: Comparable>(_ lower: T, _ upper: T) -> ClosedRange<T>? {
    guard lower <= upper else { return nil }
    return lower...upper
}
private func parseDate(_ s: String, now: Date) -> ClosedRange<UInt32>? {
    var cal = Calendar.current; cal.timeZone = .current
    let today = cal.startOfDay(for: now)
    let t = s.lowercased()
    let start: Date?, end: Date?
    switch t {
    case "today": start = today; end = cal.date(byAdding: .day, value: 1, to: today)
    case "yesterday": start = cal.date(byAdding: .day, value: -1, to: today); end = today
    case "week": start = cal.dateInterval(of: .weekOfYear, for: now)?.start; end = cal.dateInterval(of: .weekOfYear, for: now)?.end
    case "month": start = cal.dateInterval(of: .month, for: now)?.start; end = cal.dateInterval(of: .month, for: now)?.end
    case "year": start = cal.dateInterval(of: .year, for: now)?.start; end = cal.dateInterval(of: .year, for: now)?.end
    default:
        if let unit = t.last, ["h", "d", "w"].contains(unit), let n = Int(t.dropLast()), n >= 0 {
            let multiplier = unit == "h" ? 3_600 : unit == "d" ? 86_400 : 604_800
            let (seconds, overflow) = n.multipliedReportingOverflow(by: multiplier)
            guard !overflow, seconds <= 100 * 365 * 24 * 60 * 60 else { return nil }
            start = now.addingTimeInterval(TimeInterval(-seconds)); end = now.addingTimeInterval(1)
        } else if let dots = t.range(of: ".."), let a = datePart(String(t[..<dots.lowerBound])), let b = datePart(String(t[dots.upperBound...])) {
            return dateRange(a.start, b.end.addingTimeInterval(-1))
        } else if t.hasPrefix(">"), let d = datePart(String(t.dropFirst())) {
            guard let lower = wholeSeconds(d.end), lower >= 0, lower <= Int64(UInt32.max), let bound = UInt32(exactly: lower) else { return nil }
            return checkedRange(bound, UInt32.max)
        } else if t.hasPrefix("<"), let d = datePart(String(t.dropFirst())) {
            guard let start = wholeSeconds(d.start) else { return nil }
            let (upper, overflow) = start.subtractingReportingOverflow(1)
            guard !overflow, upper >= 0 else { return nil }
            return checkedRange(0, UInt32(clamping: upper))
        }
        else if let d = datePart(t) { start = d.start; end = d.end }
        else { return nil }
    }
    guard let a = start, let b = end else { return nil }
    return dateRange(a, b.addingTimeInterval(-1))
}
private func dateRange(_ start: Date, _ end: Date) -> ClosedRange<UInt32>? {
    guard start <= end else { return nil }
    return checkedRange(stamp(start), stamp(end))
}
private func stamp(_ d: Date) -> UInt32 {
    let seconds = d.timeIntervalSince1970
    guard seconds.isFinite else { return seconds.sign == .minus ? 0 : .max }
    if seconds <= 0 { return 0 }
    if seconds >= Double(UInt32.max) { return .max }
    return UInt32(seconds.rounded(.towardZero))
}
private func wholeSeconds(_ d: Date) -> Int64? {
    let seconds = d.timeIntervalSince1970
    guard seconds.isFinite else { return nil }
    return Int64(exactly: seconds.rounded(.towardZero))
}
private func datePart(_ s: String) -> (start: Date, end: Date)? {
    let rawParts = s.split(separator: "-", omittingEmptySubsequences: false)
    guard (1...3).contains(rawParts.count), rawParts.allSatisfy({ !$0.isEmpty }) else { return nil }
    let parts = rawParts.compactMap { Int($0) }
    guard parts.count == rawParts.count, parts[0] >= 1970 else { return nil }
    var c = DateComponents(); c.year = parts[0]; c.month = parts.count > 1 ? parts[1] : 1; c.day = parts.count > 2 ? parts[2] : 1
    var cal = Calendar.current; cal.timeZone = .current
    guard let d = cal.date(from: c), cal.dateComponents([.year, .month, .day], from: d) == c else { return nil }
    let unit: Calendar.Component = parts.count == 1 ? .year : parts.count == 2 ? .month : .day
    guard let end = cal.date(byAdding: unit, value: 1, to: d) else { return nil }
    return (d, end)
}

fileprivate final class Pinyin {
    fileprivate static let shared = Pinyin()
    private let offsets: [UInt32]
    private let bytes: [UInt8]
    private init() {
        let chars = (0x4e00...0x9fff).compactMap(UnicodeScalar.init).map(String.init)
        let joined = NSMutableString(string: chars.joined(separator: "\n"))
        CFStringTransform(joined, nil, kCFStringTransformMandarinLatin, false)
        CFStringTransform(joined, nil, kCFStringTransformStripDiacritics, false)
        var parts = (joined as String).components(separatedBy: "\n")
        if parts.count != chars.count {
            parts = chars.map { c in
                let m = NSMutableString(string: c)
                CFStringTransform(m, nil, kCFStringTransformMandarinLatin, false)
                CFStringTransform(m, nil, kCFStringTransformStripDiacritics, false)
                return m as String
            }
        }
        var o: [UInt32] = [0], b: [UInt8] = []
        for p in parts {
            let clean = p.lowercased().utf8.filter { $0 >= 97 && $0 <= 122 }
            b.append(contentsOf: clean); o.append(UInt32(b.count))
        }
        offsets = o; bytes = b
    }
    fileprivate func keys(for name: UnsafeBufferPointer<UInt8>, full: inout [UInt8], initials: inout [UInt8]) -> Bool {
        full.removeAll(keepingCapacity: true); initials.removeAll(keepingCapacity: true)
        var hasHan = false, i = 0
        while i < name.count {
            let b = name[i]
            if b < 128 {
                let x = b >= 65 && b <= 90 ? b + 32 : b
                full.append(x); initials.append(x); i += 1; continue
            }
            let width = b < 0xe0 ? 2 : b < 0xf0 ? 3 : 4
            guard i + width <= name.count else { break }
            let scalar: UInt32
            if width == 3 { scalar = (UInt32(b & 15) << 12) | (UInt32(name[i+1] & 63) << 6) | UInt32(name[i+2] & 63) }
            else { scalar = 0 }
            if scalar >= 0x4e00 && scalar <= 0x9fff {
                hasHan = true; let k = Int(scalar - 0x4e00), a = Int(offsets[k]), z = Int(offsets[k+1])
                if a < z { full.append(contentsOf: bytes[a..<z]); initials.append(bytes[a]) }
            } else {
                for j in i..<(i+width) { full.append(name[j]); initials.append(name[j]) }
            }
            i += width
        }
        return hasHan
    }
}

private enum ItemKind {
    case website
    case fileType
    case application
    case recommendation
    case file
    case folder
    case aiTopic
}

private enum SearchCategory: String, CaseIterable {
    case all = "全部", folder = "文件夹", application = "应用", document = "文档"
    case image = "图片", video = "视频", audio = "音频", code = "代码", archive = "压缩包"
    case aiTopic = "AI 话题"

    private static let extensionGroups: [SearchCategory: Set<String>] = [
        .document: Set("pdf txt md markdown rtf rtfd doc docx xls xlsx ppt pptx pages numbers key csv epub".split(separator: " ").map(String.init)),
        .image: Set("png jpg jpeg gif webp heic heif svg tiff tif bmp avif ico icns raw dng psd".split(separator: " ").map(String.init)),
        .video: Set("mp4 mov m4v mkv avi webm mpg mpeg flv".split(separator: " ").map(String.init)),
        .audio: Set("mp3 wav m4a aac flac aiff aif ogg opus wma".split(separator: " ").map(String.init)),
        .code: Set("swift py js jsx ts tsx html css scss json jsonl yaml yml toml xml sh zsh c h cpp hpp rs go java kt sql ipynb vue svelte".split(separator: " ").map(String.init)),
        .archive: Set("zip rar 7z tar gz bz2 xz tgz zst dmg iso".split(separator: " ").map(String.init))
    ]
    var extensions: Set<String> { Self.extensionGroups[self] ?? [] }
    func accepts(kind: ItemKind, url: URL) -> Bool {
        switch self {
        case .all: return true
        case .folder: return kind == .folder
        case .application: return kind == .application || kind == .recommendation
        case .aiTopic: return kind == .aiTopic
        default:
            guard kind == .file else { return false }
            let coreKind = Array(url.lastPathComponent.utf8).withUnsafeBufferPointer { OilFindCore.Classifier.kind(name: $0, flags: 0) }
            return extensions.contains(url.pathExtension.lowercased()) || SearchCategory.allCases.firstIndex(of: self) == Int(coreKind)
        }
    }
}

private func settingEnabled(_ key: String, defaults: UserDefaults = .standard) -> Bool {
    defaults.object(forKey: key) as? Bool ?? true
}


private struct SearchItem {
    let kind: ItemKind
    let title: String
    let subtitle: String
    let url: URL
    let score: Int
    let modifiedAt: Date
    var topic: LocalAITopic? = nil
    var preferenceScore: Double = 0
}

// Metadata-only topic discovery, inspired by Oil Find's open-source topic integration.
// Source databases are opened read-only; no transcripts or tool logs are bulk-indexed.
private struct LocalAITopic {
    let id: String
    let provider: String
    let title: String
    let excerpt: String
    let project: String
    let modified: Date
    let link: URL?
    let record: URL?

    var searchItem: SearchItem {
        let place = project.isEmpty ? "" : " · " + URL(fileURLWithPath: project).lastPathComponent
        let availability = link == nil && record == nil ? " · 仅历史摘要" : ""
        return SearchItem(kind: .aiTopic, title: title,
            subtitle: "\(provider)\(place)\(availability) · \(String(excerpt.replacingOccurrences(of: "\n", with: " ").prefix(150)))",
            url: link ?? record ?? URL(fileURLWithPath: "/"), score: 0, modifiedAt: modified, topic: self)
    }
}

private func topicLink(id: String, provider: String) -> URL? {
    guard provider == "Codex", UUID(uuidString: id) != nil else { return nil }
    return URL(string: "codex://threads/" + id)
}

private func topicMatches(_ topic: LocalAITopic, query: String) -> Bool {
    let words = query.split(whereSeparator: \.isWhitespace).map(String.init)
    let text = [topic.title, topic.excerpt, topic.project, topic.provider].joined(separator: "\n")
    return words.allSatisfy { text.range(of: $0, options: [.caseInsensitive, .diacriticInsensitive]) != nil }
}

private enum TopicReadError: Error { case unavailable }
private func visitTopicRows(database: URL, sql: String, visit: ([String: String]) throws -> Void) throws {
    var db: OpaquePointer?
    guard sqlite3_open_v2(database.path, &db, SQLITE_OPEN_READONLY | SQLITE_OPEN_NOMUTEX, nil) == SQLITE_OK else {
        if let db { sqlite3_close(db) }; throw TopicReadError.unavailable
    }
    defer { sqlite3_close(db) }
    sqlite3_busy_timeout(db, 100)
    var statement: OpaquePointer?
    guard sqlite3_prepare_v2(db, sql, -1, &statement, nil) == SQLITE_OK else { throw TopicReadError.unavailable }
    defer { sqlite3_finalize(statement) }
    var count = 0
    let names = (0..<sqlite3_column_count(statement)).map { String(cString: sqlite3_column_name(statement, $0)) }
    var status = sqlite3_step(statement)
    while status == SQLITE_ROW && count < 10_000 {
        var row: [String: String] = [:]
        for column in 0..<sqlite3_column_count(statement) {
            let name = names[Int(column)]
            row[name] = sqlite3_column_text(statement, column).map { String(cString: $0) } ?? ""
        }
        try visit(row); count += 1; status = sqlite3_step(statement)
    }
    guard status == SQLITE_DONE || count == 10_000 else { throw TopicReadError.unavailable }
}

private final class LocalAITopicCatalog {
    private var cached: [LocalAITopic] = []
    private var cachedSources: Set<String> = []
    private var cachedAt = Date.distantPast
    private var cachedNote = ""
    private let home: URL
    init(home: URL = FileManager.default.homeDirectoryForCurrentUser) { self.home = home }

    func releaseCache() {
        cached = []; cachedSources = []; cachedAt = .distantPast; cachedNote = ""
    }

    func load(sources: Set<String>, cancelled: () -> Bool) -> ([LocalAITopic], String) {
        guard !sources.isEmpty else { return ([], "请在设置中开启 Codex 或 Claude 来源") }
        if sources == cachedSources && Date().timeIntervalSince(cachedAt) < 5 { return (cached, cachedNote) }
        var topics: [LocalAITopic] = [], failures: [String] = []
        let manager = FileManager.default
        if sources.contains("Codex"), !cancelled() {
            let root = home.appendingPathComponent(".codex")
            let databases = ((try? manager.contentsOfDirectory(at: root, includingPropertiesForKeys: nil)) ?? [])
                .filter { $0.lastPathComponent.hasPrefix("state_") && $0.pathExtension == "sqlite" }
                .sorted { (Int($0.deletingPathExtension().lastPathComponent.dropFirst(6)) ?? 0) > (Int($1.deletingPathExtension().lastPathComponent.dropFirst(6)) ?? 0) }
            if let database = databases.first {
                do {
                    var columns = Set<String>()
                    try visitTopicRows(database: database, sql: "PRAGMA table_info(threads)") { row in
                        if let name = row["name"] { columns.insert(name) }
                    }
                    guard columns.contains("id"), columns.contains("title") else { throw TopicReadError.unavailable }
                    func column(_ name: String, fallback: String = "''") -> String { columns.contains(name) ? "COALESCE(\(name),\(fallback))" : fallback }
                    let title = columns.contains("name") ? "COALESCE(NULLIF(name,''),title,'')" : "COALESCE(title,'')"
                    let sql = "SELECT id,substr(\(title),1,120) AS title,substr(\(column("first_user_message")),1,2000) AS excerpt,substr(\(column("preview")),1,1000) AS preview,\(column("cwd")) AS project,\(column("updated_at", fallback: "0")) AS modified,\(column("source")) AS source FROM threads ORDER BY \(column("updated_at", fallback: "0")) DESC LIMIT 10000"
                    try visitTopicRows(database: database, sql: sql) { row in
                        if cancelled() { throw CancellationError() }
                        guard let id = row["id"], let link = topicLink(id: id, provider: "Codex"), !(row["source"] ?? "").contains("subagent") else { return }
                        let excerpt = [row["excerpt"], row["preview"]].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: "\n")
                        let title = (row["title"] ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
                        guard !title.isEmpty || !excerpt.isEmpty else { return }
                        topics.append(LocalAITopic(id: id, provider: "Codex", title: title.isEmpty ? String(excerpt.prefix(80)) : title,
                            excerpt: excerpt, project: row["project"] ?? "", modified: Date(timeIntervalSince1970: Double(row["modified"] ?? "") ?? 0), link: link, record: nil))
                    }
                } catch is CancellationError {
                    return ([], "已取消")
                } catch {
                    topics.removeAll()
                    failures.append("Codex 目录暂不可读")
                }
            } else { failures.append("未发现本机 Codex 话题目录") }
        }
        if sources.contains("Claude"), !cancelled() {
            let root = home.appendingPathComponent(".claude/projects")
            let projects = (try? manager.contentsOfDirectory(at: root, includingPropertiesForKeys: nil, options: [.skipsHiddenFiles])) ?? []
            var seen = Set<String>()
            let formatter = ISO8601DateFormatter()
            for project in projects.prefix(500) {
                if topics.count >= 10_000 { failures.append("话题目录达到一万条上限"); break }
                if cancelled() { return ([], "已取消") }
                let index = project.appendingPathComponent("sessions-index.json")
                guard let size = try? index.resourceValues(forKeys: [.fileSizeKey]).fileSize, size < 8 * 1024 * 1024,
                      let data = try? Data(contentsOf: index),
                      let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
                      let entries = object["entries"] as? [[String: Any]] else { continue }
                for entry in entries.prefix(10_000) {
                    if topics.count >= 10_000 || cancelled() { break }
                    guard let id = entry["sessionId"] as? String, UUID(uuidString: id) != nil,
                          entry["isSidechain"] as? Bool != true, seen.insert(id).inserted else { continue }
                    let prompt = String((entry["firstPrompt"] as? String ?? "").prefix(2000))
                    let title = String((entry["summary"] as? String ?? entry["customTitle"] as? String ?? prompt).prefix(120)).replacingOccurrences(of: "\n", with: " ")
                    guard !title.isEmpty else { continue }
                    formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
                    let stamp = entry["modified"] as? String ?? ""
                    var date = formatter.date(from: stamp)
                    if date == nil { formatter.formatOptions = [.withInternetDateTime]; date = formatter.date(from: stamp) }
                    let path = entry["fullPath"] as? String ?? ""
                    let record = path.hasPrefix("/") && manager.fileExists(atPath: path) ? URL(fileURLWithPath: path) : nil
                    topics.append(LocalAITopic(id: id, provider: "Claude", title: title, excerpt: prompt,
                        project: entry["projectPath"] as? String ?? "", modified: date ?? .distantPast, link: nil, record: record))
                }
            }
            if projects.isEmpty { failures.append("未发现本机 Claude 话题目录") }
        }
        guard !cancelled() else { return ([], "已取消") }
        topics.sort { $0.modified > $1.modified }
        let note = "标题、摘要与开场内容 · 本机 \(topics.count) 条" + (failures.isEmpty ? "" : " · " + failures.joined(separator: "；"))
        cached = topics; cachedSources = sources; cachedAt = Date(); cachedNote = note
        return (topics, note)
    }
}

private struct IndexedFile: Codable {
    let url: URL
    let name: String
    let modifiedAt: Date
    let isDirectory: Bool
    var size: UInt64? = nil
    var pinyin: String? = nil
    var initials: String? = nil
    var kind: ItemKind { url.pathExtension.lowercased() == "app" ? .application : (isDirectory ? .folder : .file) }
}

private struct HiddenConfigActivity {
    let url: URL
    let modifiedAt: Date
    let recentChanges: Int
    let isDirectory: Bool
    let reachedLimit: Bool
}

private struct InstalledApplication {
    let url: URL
    let name: String
    let searchable: String
    let bundleID: String
    let useCount: Int
    let lastUsedAt: Date?
    let isRunning: Bool
    var personalPriority: Int = 0
}

private struct Bookmark: Decodable {
    let title: String
    let url: String
    let keywords: [String]
    var priority: Int? = nil
}

private struct ApplicationPreference: Decodable {
    let bundleID: String
    let name: String?
    let keywords: [String]
    let priority: Int?
}
private struct LauncherProfile: Decodable {
    let schemaVersion: Int
    let applications: [ApplicationPreference]
    let websites: [Bookmark]
    static let empty = LauncherProfile(schemaVersion: 1, applications: [], websites: [])
}
private let launcherProfileURL = FileManager.default.homeDirectoryForCurrentUser
    .appendingPathComponent("Library/Application Support/com.tang.miaosou/launcher-profile.json")
private func safeBookmarkURL(_ text: String) -> URL? {
    guard !text.contains(where: { $0.isWhitespace }), let parts = URLComponents(string: text),
          ["http", "https"].contains(parts.scheme?.lowercased() ?? ""), parts.host?.isEmpty == false,
          parts.user == nil, parts.password == nil else { return nil }
    return parts.url
}
private func loadLauncherProfile(at url: URL = launcherProfileURL) -> LauncherProfile {
    guard let size = try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize, size <= 1_048_576,
          let data = try? Data(contentsOf: url), let profile = try? JSONDecoder().decode(LauncherProfile.self, from: data),
          profile.schemaVersion == 1, profile.applications.count <= 100, profile.websites.count <= 100 else { return .empty }
    return profile
}
private let launcherProfile = loadLauncherProfile()
private func preference(for bundleID: String) -> ApplicationPreference? {
    launcherProfile.applications.first { $0.bundleID == bundleID }
}
private func launcherUseKey(url: URL, kind: ItemKind) -> String? {
    if kind == .website { return "web:" + url.absoluteString }
    guard kind == .application || kind == .recommendation,
          let id = Bundle(url: url)?.bundleIdentifier else { return nil }
    return "app:" + id
}
private func launcherUseBoost(_ key: String, defaults: UserDefaults = .standard) -> Double {
    let count = max(0, (defaults.dictionary(forKey: "launcherOpenCounts")?[key] as? Int) ?? 0)
    return min(100, log2(Double(count) + 1) * 10)
}
private func recordLauncherUse(_ key: String, defaults: UserDefaults = .standard) {
    var counts = defaults.dictionary(forKey: "launcherOpenCounts") as? [String: Int] ?? [:]
    counts[key] = min(100_000, max(0, counts[key] ?? 0)) + 1
    defaults.set(counts, forKey: "launcherOpenCounts")
}
private func appPreferenceScore(_ app: InstalledApplication) -> Double {
    Double(app.personalPriority) + launcherUseBoost("app:" + app.bundleID)
}
private func prioritizedLauncherResults(_ items: [SearchItem]) -> [SearchItem] {
    items.sorted {
        if $0.score != $1.score { return $0.score < $1.score }
        if $0.preferenceScore != $1.preferenceScore { return $0.preferenceScore > $1.preferenceScore }
        return $0.title.localizedStandardCompare($1.title) == .orderedAscending
    }
}
private func mergedBookmarks(_ bundled: [Bookmark], personal: [Bookmark]) -> [Bookmark] {
    var results = bundled.filter { safeBookmarkURL($0.url) != nil }
    for bookmark in personal where !bookmark.title.isEmpty && safeBookmarkURL(bookmark.url) != nil {
        if let index = results.firstIndex(where: { $0.url == bookmark.url }) {
            let old = results[index]
            results[index] = Bookmark(title: old.title, url: old.url,
                keywords: Array(Set(old.keywords + bookmark.keywords)).sorted(), priority: bookmark.priority ?? old.priority)
        } else { results.append(bookmark) }
    }
    return results
}
private func favoriteWebsiteResults(_ bookmarks: [Bookmark]) -> [SearchItem] {
    bookmarks.compactMap { bookmark -> SearchItem? in
        guard let url = safeBookmarkURL(bookmark.url) else { return nil }
        let priority = Double(min(100, max(0, bookmark.priority ?? 0))) + launcherUseBoost("web:" + url.absoluteString)
        guard priority > 0 else { return nil }
        return SearchItem(kind: .website, title: bookmark.title, subtitle: bookmark.url, url: url,
                          score: 0, modifiedAt: .distantPast, preferenceScore: priority)
    }.sorted { $0.preferenceScore == $1.preferenceScore ? $0.title < $1.title : $0.preferenceScore > $1.preferenceScore }
      .prefix(4).map { $0 }
}

private let appAliases: [String: [String]] = [
    "com.liguangming.Shadowrocket": ["小火箭", "代理", "shadow rocket"],
    "com.apple.Music": ["Apple Music", "苹果音乐"]
]

private let fileTypeCatalog: [(extension: String, label: String)] = [
    ("pdf", "PDF 文档"),
    ("md", "Markdown 文档"),
    ("docx", "Word 文档"),
    ("xlsx", "Excel 表格"),
    ("pptx", "PowerPoint 演示"),
    ("png", "PNG 图片"),
    ("webp", "WebP 图片"),
    ("jpg", "JPEG 图片"),
    ("mp4", "MP4 视频"),
    ("txt", "纯文本"),
    ("csv", "CSV 数据"),
    ("zip", "ZIP 压缩包"),
    ("py", "Python 源码")
]

private func loadBookmarks() -> [Bookmark] {
    let bundled = Bundle.main.url(forResource: "bookmarks", withExtension: "json")
        .flatMap { try? Data(contentsOf: $0) }.flatMap { try? JSONDecoder().decode([Bookmark].self, from: $0) } ?? []
    return mergedBookmarks(bundled, personal: launcherProfile.websites)
}

private func bookmarkResults(query: String, bookmarks: [Bookmark]) -> [SearchItem] {
    let matches = bookmarks.compactMap { bookmark -> SearchItem? in
        guard let url = safeBookmarkURL(bookmark.url) else { return nil }
        let names = [bookmark.title, url.host ?? ""] + bookmark.keywords
        var score = names.compactMap { fuzzyScore(query: query, candidate: $0) }.min()
        let words = query.split(whereSeparator: \.isWhitespace).map { normalized(String($0)) }.filter { !$0.isEmpty }
        let searchable = normalized(names.joined(separator: " "))
        if words.count > 1 && words.allSatisfy({ searchable.contains($0) }) { score = min(score ?? 40, 40) }
        guard let score, score < 100 else { return nil }
        let priority = Double(min(100, max(0, bookmark.priority ?? 0))) + launcherUseBoost("web:" + url.absoluteString)
        return SearchItem(kind: .website, title: bookmark.title, subtitle: bookmark.url, url: url,
                          score: score, modifiedAt: .distantPast, preferenceScore: priority)
    }
    return Array(prioritizedLauncherResults(matches).prefix(8))
}

private func directWebsiteResult(query: String) -> SearchItem? {
    let text = normalizedSearchInput(query).trimmingCharacters(in: .whitespacesAndNewlines)
    guard !text.isEmpty, !text.contains(where: \.isWhitespace) else { return nil }
    let lowercased = text.lowercased()
    let candidate: String
    if lowercased.hasPrefix("https://") || lowercased.hasPrefix("http://") {
        candidate = text
    } else if lowercased.hasPrefix("www.") {
        candidate = "https://\(text)"
    } else {
        return nil
    }
    guard let components = URLComponents(string: candidate),
          let scheme = components.scheme?.lowercased(),
          scheme == "https" || scheme == "http",
          components.host?.isEmpty == false,
          components.user == nil,
          components.password == nil,
          let url = components.url
    else { return nil }
    return SearchItem(
        kind: .website,
        title: "用 Chrome 打开 \(components.host ?? url.absoluteString)",
        subtitle: url.absoluteString,
        url: url,
        score: -1,
        modifiedAt: .distantPast
    )
}

private func fileExtensionQuery(_ query: String) -> String? {
    let trimmed = normalizedSearchInput(query).trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
    guard trimmed.hasPrefix("."), trimmed.count > 1 else { return nil }
    let value = String(trimmed.dropFirst())
    guard value.count <= 10, value.allSatisfy({ $0.isLetter || $0.isNumber }) else { return nil }
    return value
}

private func normalizedSearchInput(_ text: String) -> String {
    // Normalize mode prefixes, never punctuation inside a copied filename or URL.
    guard let first = text.first, "。．＠".contains(first), !text.contains("/"), !text.contains("\\") else { return text }
    return text.replacingOccurrences(of: "。", with: ".")
        .replacingOccurrences(of: "．", with: ".")
        .replacingOccurrences(of: "，", with: ",")
        .replacingOccurrences(of: "＠", with: "@")
}

private func hiddenConfigQuery(_ query: String) -> String? {
    let trimmed = normalizedSearchInput(query).trimmingCharacters(in: .whitespacesAndNewlines)
    guard trimmed.hasPrefix("@") else { return nil }
    return String(trimmed.dropFirst()).trimmingCharacters(in: .whitespacesAndNewlines)
}

private func spaceQuickLookEligible(query: String, kind: ItemKind) -> Bool {
    switch kind {
    case .file, .folder: return true
    default: return false
    }
}

private func hiddenConfigActivity(at url: URL, now: Date, scanLimit: Int = 5_000, cancelled: () -> Bool = { false }) -> HiddenConfigActivity {
    let keys: Set<URLResourceKey> = [.contentModificationDateKey, .isDirectoryKey, .isSymbolicLinkKey]
    let values = try? url.resourceValues(forKeys: keys)
    let isDirectory = values?.isDirectory == true
    var latest = values?.contentModificationDate ?? .distantPast
    let cutoff = now.addingTimeInterval(-30 * 86_400)
    var recentChanges = !isDirectory && latest >= cutoff ? 1 : 0
    var checked = 0
    var reachedLimit = false

    if isDirectory, values?.isSymbolicLink != true,
       let enumerator = FileManager.default.enumerator(
        at: url,
        includingPropertiesForKeys: Array(keys),
        options: [.skipsPackageDescendants]
       ) {
        let ignoredDirectories = Set([".git", "node_modules", "Caches", "Cache", "cache", "tmp"])
        while let child = enumerator.nextObject() as? URL {
            if cancelled() { break }
            checked += 1
            if checked > scanLimit {
                reachedLimit = true
                break
            }
            let childValues = try? child.resourceValues(forKeys: keys)
            if childValues?.isDirectory == true, ignoredDirectories.contains(child.lastPathComponent) {
                enumerator.skipDescendants()
                continue
            }
            guard childValues?.isDirectory != true else { continue }
            let modifiedAt = childValues?.contentModificationDate ?? .distantPast
            latest = max(latest, modifiedAt)
            if modifiedAt >= cutoff { recentChanges += 1 }
        }
    }

    return HiddenConfigActivity(
        url: url,
        modifiedAt: latest,
        recentChanges: recentChanges,
        isDirectory: isDirectory,
        reachedLimit: reachedLimit
    )
}

private func hiddenConfigResults(query: String, home: URL = FileManager.default.homeDirectoryForCurrentUser, now: Date = Date(), cancelled: () -> Bool = { false }) -> [SearchItem] {
    let keys: Set<URLResourceKey> = [.contentModificationDateKey, .isDirectoryKey, .isSymbolicLinkKey]
    let ignored = Set([".DS_Store", ".Trash", ".cache", ".localized"])
    let urls = (try? FileManager.default.contentsOfDirectory(
        at: home,
        includingPropertiesForKeys: Array(keys),
        options: []
    )) ?? []

    return urls.compactMap { url -> SearchItem? in
        guard !cancelled() else { return nil }
        let name = url.lastPathComponent
        guard name.hasPrefix("."), name.count > 1, !ignored.contains(name) else { return nil }
        let matchScore: Int
        if query.isEmpty {
            matchScore = 0
        } else {
            guard let score = fuzzyScore(query: query, candidate: name), score < 100 else { return nil }
            matchScore = score
        }
        let activity = hiddenConfigActivity(at: url, now: now, cancelled: cancelled)
        let count = "\(activity.recentChanges)\(activity.reachedLimit ? "+" : "")"
        let date = activity.modifiedAt == .distantPast
            ? "未知时间"
            : DateFormatter.localizedString(from: activity.modifiedAt, dateStyle: .short, timeStyle: .short)
        return SearchItem(
            kind: activity.isDirectory ? .folder : .file,
            title: name,
            subtitle: "近 30 天改动 \(count) 项 · \(date) · \(url.path)",
            url: url,
            score: matchScore * 10_000 - min(activity.recentChanges, 9_999),
            modifiedAt: activity.modifiedAt
        )
    }
    .sorted { $0.score == $1.score ? $0.modifiedAt > $1.modifiedAt : $0.score < $1.score }
    .prefix(40)
    .map { $0 }
}

private func fileTypeSuggestions() -> [SearchItem] {
    fileTypeCatalog.enumerated().map { index, type in
        SearchItem(
            kind: .fileType,
            title: ".\(type.extension)",
            subtitle: "\(type.label) · 按最近修改时间排序",
            url: URL(fileURLWithPath: "/"),
            score: index,
            modifiedAt: .distantPast
        )
    }
}

private func datedPathSubtitle(url: URL, modifiedAt: Date) -> String {
    guard modifiedAt != .distantPast else { return url.deletingLastPathComponent().path }
    let date = DateFormatter.localizedString(from: modifiedAt, dateStyle: .short, timeStyle: .short)
    return "\(date) · \(url.deletingLastPathComponent().path)"
}

private func normalized(_ text: String) -> String {
    text.folding(options: [.caseInsensitive, .diacriticInsensitive], locale: .current)
        .filter { $0.isLetter || $0.isNumber }
        .lowercased()
}

private func fuzzyScore(query: String, candidate: String) -> Int? {
    let needle = Array(normalized(query))
    let haystack = Array(normalized(candidate))
    guard !needle.isEmpty else { return 0 }

    let normalizedNeedle = String(needle)
    let normalizedHaystack = String(haystack)
    if normalizedNeedle == normalizedHaystack { return 0 }
    if normalizedHaystack.hasPrefix(normalizedNeedle) { return 10 }
    if let range = normalizedHaystack.range(of: normalizedNeedle) {
        return 20 + normalizedHaystack.distance(from: normalizedHaystack.startIndex, to: range.lowerBound)
    }

    var queryIndex = 0
    var firstMatch = 0
    var lastMatch = 0
    for (index, character) in haystack.enumerated() where queryIndex < needle.count {
        if character == needle[queryIndex] {
            if queryIndex == 0 { firstMatch = index }
            lastMatch = index
            queryIndex += 1
        }
    }
    guard queryIndex == needle.count else { return nil }
    return 100 + firstMatch + (lastMatch - firstMatch - needle.count)
}

private func isInternalApplication(_ url: URL) -> Bool {
    let path = url.standardizedFileURL.path
    if path == "/System/Library/CoreServices/Finder.app" { return false }
    return path.hasPrefix("/System/Library/")
        || path.hasPrefix("/System/Volumes/")
        || path.hasPrefix("/System/Cryptexes/")
        || path.contains("/Library/Daemon Containers/")
        || path.contains("/Library/Caches/")
        || path.contains("/Placeholders-v6.noindex/")
        || path.contains("/.Trash/")
        || url.deletingLastPathComponent().pathComponents.contains { $0.lowercased().hasSuffix(".app") }
}

private func applicationSearchTerms(url: URL, name: String, bundleID: String, bundle: Bundle?) -> String {
    let names = [name, url.deletingPathExtension().lastPathComponent,
                 bundle?.infoDictionary?["CFBundleName"] as? String,
                 bundle?.infoDictionary?["CFBundleDisplayName"] as? String,
                 bundle?.localizedInfoDictionary?["CFBundleName"] as? String,
                 bundle?.localizedInfoDictionary?["CFBundleDisplayName"] as? String].compactMap { $0 }
    let appleNames = bundleID.hasPrefix("com.apple.") ? names.flatMap { ["Apple " + $0, "苹果" + $0] } : []
    let personal = preference(for: bundleID)
    var searchable = names + appleNames
    searchable.append(bundleID)
    searchable += appAliases[bundleID, default: []]
    if let personal { searchable += personal.keywords; searchable.append(personal.name ?? "") }
    return searchable.joined(separator: " ")
}

private func applicationMatchScore(query: String, parsed: Query, app: InstalledApplication) -> Int? {
    let file = IndexedFile(url: app.url, name: app.name, modifiedAt: app.lastUsedAt ?? .distantPast, isDirectory: true)
    let displayScore = fileMatchScore(parsed, file: file, cancelled: { false })
    // Spaces separate application keywords; only explicit search syntax bypasses aliases.
    guard !query.contains(where: { ":/!*?|\"".contains($0) }) else { return displayScore }
    let exactNames = [app.name, (app.name as NSString).deletingPathExtension, app.url.deletingPathExtension().lastPathComponent] + appAliases[app.bundleID, default: []] + (preference(for: app.bundleID)?.keywords ?? [])
    if exactNames.contains(where: { normalized($0) == normalized(query) }) { return 0 }
    let terms = query.split(whereSeparator: \.isWhitespace).map { normalized(String($0)) }.filter { !$0.isEmpty }
    guard !terms.isEmpty else { return displayScore }
    let searchable = normalized(app.searchable)
    if terms.allSatisfy({ searchable.contains($0) }) { return min(displayScore ?? 40, 40) }
    if terms.count == 1 { return displayScore ?? exactNames.compactMap { fuzzyScore(query: query, candidate: $0) }.min() }
    return nil
}

private func installedApplications() -> [InstalledApplication] {
    let roots = [
        URL(fileURLWithPath: "/Applications"),
        URL(fileURLWithPath: "/System/Applications"),
        FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Applications")
    ]
    var seen = Set<String>()
    var applications: [InstalledApplication] = []
    let runningPaths = Set(NSWorkspace.shared.runningApplications.compactMap {
        $0.bundleURL?.standardizedFileURL.path
    })

    var candidateURLs: [URL] = []
    for personal in launcherProfile.applications {
        if let url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: personal.bundleID),
           Bundle(url: url)?.bundleIdentifier == personal.bundleID { candidateURLs.append(url) }
    }
    let preferredPaths = Set(candidateURLs.map { canonicalFileURL($0).path })
    for root in roots where FileManager.default.fileExists(atPath: root.path) {
        guard let enumerator = FileManager.default.enumerator(
            at: root,
            includingPropertiesForKeys: [.isApplicationKey, .localizedNameKey],
            options: [.skipsHiddenFiles, .skipsPackageDescendants]
        ) else { continue }

        // Directory enumeration skips symlink apps such as the system Safari entry.
        let direct = (try? FileManager.default.contentsOfDirectory(at: root, includingPropertiesForKeys: nil)) ?? []
        candidateURLs += direct + enumerator.compactMap { $0 as? URL }
    }
    for url in candidateURLs where url.pathExtension.lowercased() == "app" {
            guard FileManager.default.fileExists(atPath: url.path), !isInternalApplication(url) else { continue }
            let path = url.standardizedFileURL.path
            guard seen.insert(path).inserted else { continue }
            let bundle = Bundle(url: url)
            let metadata = MDItemCreate(kCFAllocatorDefault, path as CFString)
            let name = (try? url.resourceValues(forKeys: [.localizedNameKey]).localizedName)
                ?? bundle?.object(forInfoDictionaryKey: "CFBundleDisplayName") as? String
                ?? url.deletingPathExtension().lastPathComponent
            let bundleID = bundle?.bundleIdentifier
                ?? (metadata.flatMap { MDItemCopyAttribute($0, "kMDItemCFBundleIdentifier" as CFString) } as? String)
                ?? ""
            let useCount = (metadata.flatMap { MDItemCopyAttribute($0, "kMDItemUseCount" as CFString) } as? NSNumber)?.intValue ?? 0
            let lastUsedAt = metadata.flatMap { MDItemCopyAttribute($0, "kMDItemLastUsedDate" as CFString) } as? Date
            applications.append(InstalledApplication(
                url: url,
                name: name,
                searchable: applicationSearchTerms(url: url, name: name, bundleID: bundleID, bundle: bundle),
                bundleID: bundleID,
                useCount: useCount,
                lastUsedAt: lastUsedAt,
                isRunning: runningPaths.contains(path),
                personalPriority: min(100, max(0, preference(for: bundleID)?.priority ?? 0) + (preferredPaths.contains(canonicalFileURL(url).path) ? 2 : 0))
            ))
    }
    return applications.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
}

private func recommendationScore(_ app: InstalledApplication, now: Date = Date()) -> Double {
    let ageDays = app.lastUsedAt.map { max(0, now.timeIntervalSince($0) / 86_400) } ?? 60
    let frequency = log2(Double(max(0, app.useCount)) + 1) * 15
    let recency = max(0, 30 - ageDays) * 4
    return frequency + recency - min(ageDays, 180) + (app.isRunning ? 10 : 0)
}

private func recommendedApplications(
    _ applications: [InstalledApplication],
    excluding bundleID: String?,
    now: Date = Date()
) -> [InstalledApplication] {
    applications
        .filter { app in
            app.bundleID != "com.tang.miaosou"
                && app.bundleID != bundleID
                && (app.useCount > 0 || app.lastUsedAt != nil || app.isRunning || appPreferenceScore(app) > 0)
        }
        .sorted {
            let leftPreference = appPreferenceScore($0), rightPreference = appPreferenceScore($1)
            if leftPreference != rightPreference { return leftPreference > rightPreference }
            let left = recommendationScore($0, now: now)
            let right = recommendationScore($1, now: now)
            return left == right ? $0.name < $1.name : left > right
        }
}

private func recommendationSubtitle(_ app: InstalledApplication, now: Date = Date()) -> String {
    var details: [String] = []
    if app.isRunning { details.append("正在运行") }
    if app.useCount > 0 { details.append("使用 \(app.useCount) 次") }
    if let lastUsedAt = app.lastUsedAt {
        let days = max(0, Int(now.timeIntervalSince(lastUsedAt) / 86_400))
        details.append(days == 0 ? "今天使用" : "\(days) 天前")
    }
    return details.isEmpty ? app.url.path : details.joined(separator: " · ")
}

// One query owns cancellation and the bounded hidden/topic metadata work.
private final class SearchJob {
    private let lock = NSLock()
    private let started = Date()
    private var stopped = false
    private var wasLimited = false
    var limited: Bool { lock.lock(); defer { lock.unlock() }; return wasLimited }
    var cancelled: Bool { lock.lock(); defer { lock.unlock() }; return stopped }
    var overBudget: Bool {
        lock.lock(); defer { lock.unlock() }
        if Date().timeIntervalSince(started) > 5 { wasLimited = true; return true }
        return false
    }
    func cancel() { lock.lock(); stopped = true; lock.unlock() }
}

private func canonicalFileURL(_ url: URL) -> URL {
    guard let path = realpath(url.path, nil) else { return url.standardizedFileURL }
    defer { free(path) }
    return URL(fileURLWithPath: String(cString: path))
}
private func isWithin(_ path: String, _ root: String) -> Bool {
    root == "/" ? path.hasPrefix("/") : (path == root || path.hasPrefix(root + "/"))
}

private func indexedFile(url: URL, values: URLResourceValues) -> IndexedFile {
    var file = IndexedFile(url: url, name: url.lastPathComponent, modifiedAt: values.contentModificationDate ?? .distantPast,
                           isDirectory: values.isDirectory == true, size: values.fileSize.map { UInt64(max(0, $0)) })
    if file.name.unicodeScalars.contains(where: { (0x4e00...0x9fff).contains($0.value) }) {
        var full: [UInt8] = [], initials: [UInt8] = []
        _ = Array(file.name.utf8).withUnsafeBufferPointer { Pinyin.shared.keys(for: $0, full: &full, initials: &initials) }
        file.pinyin = String(decoding: full, as: UTF8.self)
        file.initials = String(decoding: initials, as: UTF8.self)
    }
    return file
}

private func fileQuery(_ text: String) -> Query {
    if let ext = fileExtensionQuery(text) { return Query.parse("ext:" + ext) }
    return Query.parse(text)
}

private func directPathResult(query: String, category: SearchCategory = .all) -> SearchItem? {
    let path = (Query.normalizePaste(query) as NSString).expandingTildeInPath
    guard path.hasPrefix("/"), !path.hasPrefix("//"), !path.contains("\0") else { return nil }
    let url = URL(fileURLWithPath: path).standardizedFileURL
    guard FileManager.default.fileExists(atPath: url.path),
          let values = try? url.resourceValues(forKeys: [.isDirectoryKey, .contentModificationDateKey, .fileSizeKey]) else { return nil }
    let file = indexedFile(url: url, values: values)
    guard category.accepts(kind: file.kind, url: url) else { return nil }
    return SearchItem(kind: file.kind, title: file.name, subtitle: url.deletingLastPathComponent().path,
                      url: url, score: -2, modifiedAt: file.modifiedAt)
}

private func pathMatches(_ components: [[UInt8]], path: String) -> Bool {
    let needles = components.map { String(decoding: $0, as: UTF8.self) }
    let parts = path.lowercased().precomposedStringWithCanonicalMapping.components(separatedBy: "/")
    guard !needles.isEmpty, needles.count <= parts.count else { return false }
    for start in 0...(parts.count - needles.count) {
        if needles.enumerated().allSatisfy({ i, value in
            if value.isEmpty { return true }
            if needles.count == 1 { return parts[start + i].contains(value) }
            if i == 0 { return parts[start + i].hasSuffix(value) }
            if i == needles.count - 1 { return parts[start + i].hasPrefix(value) }
            return parts[start + i] == value
        }) { return true }
    }
    return false
}

private func fileMatchScore(_ query: Query, file: IndexedFile, cancelled: () -> Bool) -> Int? {
    guard query.diagnostics.isEmpty else { return nil }
    func nameScore(_ bytes: [UInt8], sensitive: Bool = false) -> Int? {
        let needle = String(decoding: bytes, as: UTF8.self)
        let name = file.name.precomposedStringWithCanonicalMapping
        if name.range(of: needle, options: sensitive ? [] : [.caseInsensitive, .diacriticInsensitive]) != nil {
            return name.lowercased() == needle.lowercased() ? 0 : 20
        }
        if !sensitive && needle.utf8.allSatisfy({ $0 < 128 }) &&
            (file.pinyin?.contains(needle.lowercased()) == true || file.initials?.contains(needle.lowercased()) == true) { return 40 }
        return nil
    }
    func regexHit(_ regex: NSRegularExpression, _ path: Bool) -> Bool {
        let text = path ? file.url.path : file.name
        let started = Date()
        var matched = false
        regex.enumerateMatches(in: text, options: [.reportProgress], range: NSRange(text.startIndex..., in: text)) { result, _, stop in
            if cancelled() || Date().timeIntervalSince(started) > 0.02 { stop.pointee = true; return }
            if result != nil { matched = true; stop.pointee = true }
        }
        return matched
    }
    func score(_ atom: Atom) -> Int? {
        switch atom.matcher {
        case .name(let bytes, let sensitive):
            if atom.excludesAncestors && file.url.deletingLastPathComponent().pathComponents.contains(where: { $0.lowercased() == String(decoding: bytes, as: UTF8.self) }) { return 0 }
            return nameScore(bytes, sensitive: sensitive)
        case .fileName(let bytes): return file.kind == .folder ? nil : nameScore(bytes)
        case .folderName(let bytes): return file.kind == .folder ? nameScore(bytes) : nil
        case .filesOnly: return file.kind == .folder ? nil : 0
        case .foldersOnly: return file.kind == .folder ? 0 : nil
        case .path(let components): return pathMatches(components, path: file.url.path) ? 0 : nil
        case .glob(let regex, let onPath), .regex(let regex, let onPath): return regexHit(regex, onPath) ? 0 : nil
        case .ext(let extensions):
            return file.kind != .folder && extKey(file.url.pathExtension).map(extensions.contains) == true ? 0 : nil
        case .kind(let value):
            let categories: [SearchCategory] = [.all, .folder, .application, .document, .image, .video, .audio, .code, .archive]
            return Int(value) < categories.count && categories[Int(value)].accepts(kind: file.kind, url: file.url) ? 0 : nil
        case .size(let range): return file.size.map(range.contains) == true ? 0 : nil
        case .modified(let range): return range.contains(stamp(file.modifiedAt)) ? 0 : nil
        }
    }
    var total = 0
    for clause in query.clauses {
        if cancelled() { return nil }
        let scores = clause.alternatives.compactMap { atom -> Int? in
            let value = score(atom)
            return atom.negated ? (value == nil ? 0 : nil) : value
        }
        guard let best = scores.min() else { return nil }
        total += best
    }
    return total
}

private func directFileMatches(query: String, files: [IndexedFile], category: SearchCategory = .all, cancelled: () -> Bool = { false }) -> [SearchItem] {
    let parsed = fileQuery(query)
    guard parsed.diagnostics.isEmpty else { return [] }
    var matches: [SearchItem] = []
    for file in files {
        if cancelled() { return [] }
        guard category.accepts(kind: file.kind, url: file.url), let score = fileMatchScore(parsed, file: file, cancelled: cancelled) else { continue }
        matches.append(SearchItem(kind: file.kind, title: file.name, subtitle: file.url.deletingLastPathComponent().path,
                                  url: file.url, score: score, modifiedAt: file.modifiedAt))
    }
    // Foreign-machine paths can only resolve to local candidates; keep their actual location visible.
    let pastedPath = Query.normalizePaste(query)
    if matches.isEmpty, pastedPath.contains("/"), !pastedPath.contains("://"),
       parsed.clauses.count == 1, parsed.diagnostics.isEmpty {
        let name = URL(fileURLWithPath: pastedPath).lastPathComponent
        for file in files where category.accepts(kind: file.kind, url: file.url) {
            if cancelled() { return [] }
            if file.name.caseInsensitiveCompare(name) == .orderedSame {
                matches.append(SearchItem(kind: file.kind, title: file.name, subtitle: "本机同名候选 · " + file.url.path,
                                          url: file.url, score: 80, modifiedAt: file.modifiedAt))
            }
        }
    }
    let sorted = matches.sorted { $0.score == $1.score ? $0.modifiedAt > $1.modifiedAt : $0.score < $1.score }
    return fileExtensionQuery(query) == nil ? Array(sorted.prefix(200)) : sorted
}

private final class ResultCell: NSTableCellView {
    let iconView = NSImageView()
    let titleLabel = NSTextField(labelWithString: "")
    let subtitleLabel = NSTextField(labelWithString: "")
    let badgeLabel = NSTextField(labelWithString: "")

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        iconView.translatesAutoresizingMaskIntoConstraints = false
        iconView.imageScaling = .scaleProportionallyUpOrDown
        titleLabel.translatesAutoresizingMaskIntoConstraints = false
        titleLabel.font = .systemFont(ofSize: 15, weight: .semibold)
        titleLabel.lineBreakMode = .byTruncatingTail
        subtitleLabel.translatesAutoresizingMaskIntoConstraints = false
        subtitleLabel.font = .systemFont(ofSize: 11.5)
        subtitleLabel.textColor = .secondaryLabelColor
        subtitleLabel.lineBreakMode = .byTruncatingMiddle
        badgeLabel.translatesAutoresizingMaskIntoConstraints = false
        badgeLabel.font = .systemFont(ofSize: 10, weight: .medium)
        badgeLabel.alignment = .center
        badgeLabel.drawsBackground = true
        badgeLabel.wantsLayer = true
        badgeLabel.layer?.cornerRadius = 7

        [iconView, titleLabel, subtitleLabel, badgeLabel].forEach(addSubview)
        NSLayoutConstraint.activate([
            iconView.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            iconView.centerYAnchor.constraint(equalTo: centerYAnchor),
            iconView.widthAnchor.constraint(equalToConstant: 38),
            iconView.heightAnchor.constraint(equalToConstant: 38),
            titleLabel.leadingAnchor.constraint(equalTo: iconView.trailingAnchor, constant: 12),
            titleLabel.topAnchor.constraint(equalTo: topAnchor, constant: 10),
            titleLabel.trailingAnchor.constraint(lessThanOrEqualTo: badgeLabel.leadingAnchor, constant: -12),
            subtitleLabel.leadingAnchor.constraint(equalTo: titleLabel.leadingAnchor),
            subtitleLabel.topAnchor.constraint(equalTo: titleLabel.bottomAnchor, constant: 3),
            subtitleLabel.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -28),
            badgeLabel.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -28),
            badgeLabel.centerYAnchor.constraint(equalTo: titleLabel.centerYAnchor),
            badgeLabel.widthAnchor.constraint(greaterThanOrEqualToConstant: 46),
            badgeLabel.heightAnchor.constraint(equalToConstant: 20)
        ])
    }

    required init?(coder: NSCoder) { nil }
}

// The search editor keeps normal text editing; result clicks only change browsing intent.
private final class ResultsTableView: NSTableView {
    var onBrowse: (() -> Void)?
    override var acceptsFirstResponder: Bool { false }
    override func mouseDown(with event: NSEvent) { onBrowse?(); super.mouseDown(with: event) }
    override func rightMouseDown(with event: NSEvent) {
        let row = row(at: convert(event.locationInWindow, from: nil))
        if row >= 0 { selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false); onBrowse?() }
        super.rightMouseDown(with: event)
    }
}

private func copyFileURL(_ url: URL, to pasteboard: NSPasteboard, nameOnly: Bool = false) {
    pasteboard.clearContents()
    if nameOnly { pasteboard.setString(url.lastPathComponent, forType: .string) }
    else {
        pasteboard.writeObjects([url as NSURL])
        pasteboard.setString(url.path, forType: .string)
    }
}

private func isFinderRevealShortcut(keyCode: UInt16, modifiers: NSEvent.ModifierFlags) -> Bool {
    modifiers.intersection([.command, .option, .control, .shift]) == .command &&
        (Int(keyCode) == kVK_Return || Int(keyCode) == kVK_ANSI_KeypadEnter)
}

private final class SearchViewController: NSViewController, NSSearchFieldDelegate, NSTableViewDataSource, NSTableViewDelegate, QLPreviewPanelDataSource {
    private let searchField = NSSearchField()
    private lazy var categoryBar = NSSegmentedControl(labels: SearchCategory.allCases.map(\.rawValue), trackingMode: .selectOne,
                                                      target: self, action: #selector(categoryChanged))
    private lazy var settingsButton = NSButton(title: "设置", target: self, action: #selector(showSettings))
    private var selectedCategory: SearchCategory = .all
    private var settingsWindow: NSWindow?
    private let settingsIndexLabel = NSTextField(wrappingLabelWithString: "")
    private let statusLabel = NSTextField(labelWithString: "")
    private let tableView = ResultsTableView()
    private let scrollView = NSScrollView()
    private let footerLabel = NSTextField(labelWithString: "↑↓ 选择   Space 预览文件   ↩ 打开   ⌘↩ 在访达显示   可拖动文件   ⌘Space 显示/隐藏")
    private var applications = installedApplications() {
        didSet { launcherQuery = nil }
    }
    // File changes do not change launcher aliases, bookmarks or preferences.
    private var launcherQuery: String?
    private var launcherCategory: SearchCategory?
    private let bookmarks = loadBookmarks()
    private var websiteResults: [SearchItem] = []
    private var appResults: [SearchItem] = []
    private var fileResults: [SearchItem] = []
    private var topicResults: [SearchItem] = []
    private let topicCatalog = LocalAITopicCatalog()
    private var topicStatus = "搜索本机 Codex 与 Claude 的话题标题和摘要"
    private var indexSources: [OilFindCore.SearchSource] = []
    private var indexedCount = 0
    private var totalFileMatches = 0
    private var fileSearchMs = 0.0
    private var isIndexingFiles = true
    private var isSearchingHiddenConfigs = false
    private var excludedRecommendationBundleID: String?
    private var lastApplicationRefresh = Date()
    private var isRefreshingApplications = false
    private let searchQueue = DispatchQueue(label: "com.tang.miaosou.search", qos: .utility, autoreleaseFrequency: .workItem)
    private var localIndex = DiskSearchIndex()
    private var searchJob: SearchJob?
    private var indexStatus = "正在载入文件清单…"
    private var searchLimited = false
    private var isSearchingFiles = false
    private var browsingResults = false
    private var updatingResults = false
    private var fileSearchWorkItem: DispatchWorkItem?
    private var quickLookKeyMonitor: Any?
    private var previewedURL: URL?
    private var searchGeneration = 0
    private(set) var results: [SearchItem] = []

    override func loadView() {
        let effectView = NSVisualEffectView()
        effectView.material = .popover
        effectView.blendingMode = .withinWindow
        effectView.state = .active
        view = effectView

        searchField.translatesAutoresizingMaskIntoConstraints = false
        searchField.placeholderAttributedString = NSAttributedString(
            string: "搜索应用、文件或网站",
            attributes: [
                .font: NSFont.systemFont(ofSize: 18, weight: .regular),
                .foregroundColor: NSColor.secondaryLabelColor
            ]
        )
        searchField.font = .systemFont(ofSize: 18, weight: .medium)
        searchField.controlSize = .large
        searchField.bezelStyle = .roundedBezel
        searchField.focusRingType = .default
        searchField.delegate = self

        statusLabel.translatesAutoresizingMaskIntoConstraints = false
        statusLabel.font = .systemFont(ofSize: 12, weight: .medium)
        statusLabel.textColor = .secondaryLabelColor

        let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("result"))
        column.resizingMask = .autoresizingMask
        tableView.addTableColumn(column)
        tableView.headerView = nil
        tableView.rowHeight = 58
        tableView.backgroundColor = .clear
        tableView.intercellSpacing = NSSize(width: 0, height: 2)
        tableView.style = .sourceList
        tableView.dataSource = self
        tableView.delegate = self
        tableView.doubleAction = #selector(openSelected)
        tableView.target = self
        tableView.setDraggingSourceOperationMask(.copy, forLocal: false)
        let resultMenu = NSMenu()
        let revealItem = resultMenu.addItem(withTitle: "在访达中显示", action: #selector(revealSelectedInFinder), keyEquivalent: "")
        revealItem.target = self
        for (title, action) in [("快速预览", #selector(previewSelected)), ("拷贝路径和文件", #selector(copySelectedPath)), ("拷贝名称", #selector(copySelectedName))] {
            resultMenu.addItem(withTitle: title, action: action, keyEquivalent: "").target = self
        }
        tableView.menu = resultMenu
        tableView.onBrowse = { [weak self] in self?.browsingResults = true; self?.updateFooter() }

        scrollView.translatesAutoresizingMaskIntoConstraints = false
        scrollView.documentView = tableView
        scrollView.hasVerticalScroller = true
        scrollView.drawsBackground = false
        scrollView.borderType = .noBorder

        footerLabel.translatesAutoresizingMaskIntoConstraints = false
        footerLabel.font = .systemFont(ofSize: 11, weight: .medium)
        footerLabel.textColor = .secondaryLabelColor
        footerLabel.alignment = .center

        categoryBar.translatesAutoresizingMaskIntoConstraints = false
        categoryBar.selectedSegment = 0
        categoryBar.segmentStyle = .roundRect
        categoryBar.segmentDistribution = .fillEqually
        categoryBar.setAccessibilityLabel("文件分类")
        settingsButton.translatesAutoresizingMaskIntoConstraints = false
        settingsButton.bezelStyle = .inline
        settingsButton.image = NSImage(systemSymbolName: "gearshape", accessibilityDescription: "设置")
        settingsButton.imagePosition = .imageLeading
        settingsButton.setAccessibilityLabel("秒搜设置")
        [searchField, categoryBar, statusLabel, scrollView, footerLabel, settingsButton].forEach(view.addSubview)
        NSLayoutConstraint.activate([
            searchField.topAnchor.constraint(equalTo: view.topAnchor, constant: 22),
            searchField.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 24),
            searchField.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -24),
            searchField.heightAnchor.constraint(equalToConstant: 48),
            categoryBar.topAnchor.constraint(equalTo: searchField.bottomAnchor, constant: 12),
            categoryBar.leadingAnchor.constraint(equalTo: searchField.leadingAnchor),
            categoryBar.trailingAnchor.constraint(equalTo: searchField.trailingAnchor),
            categoryBar.heightAnchor.constraint(equalToConstant: 30),
            statusLabel.topAnchor.constraint(equalTo: categoryBar.bottomAnchor, constant: 10),
            statusLabel.trailingAnchor.constraint(equalTo: searchField.trailingAnchor),
            statusLabel.leadingAnchor.constraint(equalTo: searchField.leadingAnchor, constant: 2),
            scrollView.topAnchor.constraint(equalTo: statusLabel.bottomAnchor, constant: 8),
            scrollView.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 14),
            scrollView.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -14),
            scrollView.bottomAnchor.constraint(equalTo: footerLabel.topAnchor, constant: -8),
            footerLabel.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 20),
            footerLabel.trailingAnchor.constraint(equalTo: settingsButton.leadingAnchor, constant: -10),
            footerLabel.bottomAnchor.constraint(equalTo: view.bottomAnchor, constant: -12),
            settingsButton.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -20),
            settingsButton.centerYAnchor.constraint(equalTo: footerLabel.centerYAnchor),
            settingsButton.widthAnchor.constraint(equalToConstant: 66)
        ])
        updateResults()
        connectFileIndex()
        updateFooter()
        quickLookKeyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
            guard let self else { return event }
            let previewVisible = QLPreviewPanel.sharedPreviewPanelExists() && QLPreviewPanel.shared()?.isVisible == true
            guard event.window === self.view.window || previewVisible else { return event }
            return self.handleKey(event, previewVisible: previewVisible) ? nil : event
        }
    }

    override func viewDidDisappear() {
        super.viewDidDisappear()
        // Reopening already starts a fresh search. Do not retain thousands of
        // rows, old volume snapshots or AI excerpts while the launcher is hidden.
        searchGeneration += 1
        fileSearchWorkItem?.cancel(); fileSearchWorkItem = nil
        searchJob?.cancel(); searchJob = nil
        isSearchingFiles = false; isSearchingHiddenConfigs = false
        launcherQuery = nil
        results = []; fileResults = []; topicResults = []
        tableView.reloadData()
        searchQueue.async { [topicCatalog] in topicCatalog.releaseCache() }
    }

    private func connectFileIndex() {
        localIndex.onChange = { [weak self] sources, note in
            guard let self else { return }
            let sourceSetChanged = self.indexSources.map(\.id) != sources.map(\.id)
            self.indexSources = sources; self.indexedCount = self.localIndex.count
            self.indexStatus = note; self.isIndexingFiles = note.contains("正在")
            self.settingsIndexLabel.stringValue = note
            guard self.view.window?.isVisible == true else { return }
            if !sourceSetChanged && self.searchField.stringValue.isEmpty && self.selectedCategory == .all {
                // The empty launcher has no file rows. Keep its live coverage
                // count without reloading icons or recomputing favorite scores.
                let prefix = self.appResults.first?.kind == .recommendation ? "推荐打开 · 最近和常用优先" : "已找到 \(self.applications.count) 个应用"
                let status = prefix + " · " + note
                if self.statusLabel.stringValue != status { self.statusLabel.stringValue = status }
                return
            }
            if sourceSetChanged { self.performSearch() }
            else if !self.isSearchingFiles { self.performSearch(preserveResults: true) }
            else { self.updateResults() }
        }
        localIndex.onProgress = { [weak self] note in
            guard let self else { return }
            self.indexStatus = note; self.isIndexingFiles = note.contains("正在")
            self.settingsIndexLabel.stringValue = note
            if self.view.window?.isVisible == true { self.updateResults() }
        }
        localIndex.start()
    }

    @objc private func categoryChanged() {
        let index = categoryBar.selectedSegment
        guard SearchCategory.allCases.indices.contains(index) else { return }
        selectedCategory = SearchCategory.allCases[index]
        browsingResults = false; closeQuickLook(); updateFooter(); performSearch()
        view.window?.makeFirstResponder(searchField)
    }

    @objc private func showSearchHelp() {
        let alert = NSAlert()
        alert.messageText = "文件名与路径搜索"
        alert.informativeText = """
        直接粘贴：file:///…、/Users/…、~/…、中文编码路径
        也支持：带引号、终端转义、路径:行:列、Markdown 链接
        Windows 路径：查找本机候选，不能访问另一台电脑

        wd / wendang　拼音首字母 / 全拼（文档）
        项目 报告　同时包含两个词
        pdf | docx　包含任意一个词
        报告 !旧版　排除文件名或上级文件夹
        *.png / IMG_?.jpg　通配符，匹配整个名称
        ~/Desktop/ png　指定路径下查找
        ext:pdf;docx　指定扩展名
        kind:image　图片（也支持 folder/app/doc/video/audio/code/archive）
        file:报告 / folder:项目　只找文件 / 文件夹
        size:>10mb / size:1mb..5mb　按大小
        dm:today / dm:week / dm:2026-10-28　按修改时间
        case:README　区分大小写
        regex:^IMG_\\d+　正则表达式（含空格或 | 时用双引号包住）

        ⌘/ 查看用法 · ⌘Y 预览 · ⌘↩ 在访达显示
        完整本机路径可直接打开，其他搜索遵循设置里的索引范围。
        """
        alert.addButton(withTitle: "知道了")
        alert.runModal()
    }

    @objc func showSettings() {
        if let settingsWindow { NSApp.activate(ignoringOtherApps: true); settingsWindow.makeKeyAndOrderFront(nil); return }
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 500, height: 540),
                              styleMask: [.titled, .closable], backing: .buffered, defer: false)
        window.title = "秒搜设置"
        window.isReleasedWhenClosed = false
        window.level = .floating
        let stack = NSStackView()
        stack.orientation = .vertical; stack.alignment = .leading; stack.spacing = 12
        stack.translatesAutoresizingMaskIntoConstraints = false
        window.contentView?.addSubview(stack)
        if let content = window.contentView {
            NSLayoutConstraint.activate([
                stack.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: 26),
                stack.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -26),
                stack.topAnchor.constraint(equalTo: content.topAnchor, constant: 24)
            ])
        }
        func heading(_ title: String) {
            let label = NSTextField(labelWithString: title)
            label.font = .systemFont(ofSize: 15, weight: .semibold)
            stack.addArrangedSubview(label)
        }
        func note(_ text: String) {
            let label = NSTextField(wrappingLabelWithString: text)
            label.font = .systemFont(ofSize: 12); label.textColor = .secondaryLabelColor
            label.preferredMaxLayoutWidth = 448
            stack.addArrangedSubview(label)
            label.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
        }
        func checkbox(_ title: String, key: String) {
            let box = NSButton(checkboxWithTitle: title, target: self, action: #selector(settingChanged(_:)))
            box.identifier = NSUserInterfaceItemIdentifier(key)
            box.state = settingEnabled(key) ? .on : .off
            box.setAccessibilityIdentifier(key)
            stack.addArrangedSubview(box)
        }
        stack.addArrangedSubview(NSButton(title: "搜索用法（⌘/）", target: self, action: #selector(showSearchHelp)))
        heading("搜索与预览")
        checkbox("选中结果后，按空格预览", key: "previewWithSpace")
        note("打字时空格仍正常输入；⌘Y 始终可以打开预览。")
        note("文件名搜索使用本机全盘索引，不依赖 Spotlight。")
        heading("常用入口")
        note("常用清单：\(launcherProfile.applications.count) 个应用、\(launcherProfile.websites.count) 个网站。精确匹配优先，再参考常用程度；打开次数只保存在本机。")
        heading("AI 话题")
        checkbox("搜索 Codex 话题", key: "aiCodex")
        checkbox("搜索 Claude 历史摘要", key: "aiClaude")
        note("读取本机标题、摘要与开场内容，不上传；原记录缺失时会标注。")
        heading("全盘搜索范围")
        for (key, title) in diskScopeSettings { checkbox(title, key: key) }
        note("默认包含本机可读取目录和隐藏文件。改动自动重建索引。")
        stack.addArrangedSubview(NSButton(title: "查看覆盖范围与未收录原因", target: self, action: #selector(showCoverage)))
        stack.addArrangedSubview(NSButton(title: "打开完整磁盘访问设置", target: self, action: #selector(openDiskPrivacy)))
        note("受保护目录需要你在系统设置中给秒搜授权；不会自动修改权限或下载云端文件。")
        settingsIndexLabel.font = .systemFont(ofSize: 12)
        settingsIndexLabel.textColor = .secondaryLabelColor
        settingsIndexLabel.stringValue = indexStatus
        stack.addArrangedSubview(settingsIndexLabel)
        settingsIndexLabel.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
        let rebuild = NSButton(title: "重新扫描文件清单", target: self, action: #selector(rebuildIndex))
        rebuild.bezelStyle = .rounded
        stack.addArrangedSubview(rebuild)
        note("缓存、系统临时目录和虚拟/重复挂载点不收录。外置盘拔出后立即撤下其结果。")
        note("秒搜 \(Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "") · 文件名与路径仅在本机处理")
        settingsWindow = window
        stack.layoutSubtreeIfNeeded()
        window.setContentSize(NSSize(width: 500, height: max(540, stack.fittingSize.height + 48)))
        window.center(); NSApp.activate(ignoringOtherApps: true); window.makeKeyAndOrderFront(nil)
    }

    @objc private func settingChanged(_ sender: NSButton) {
        guard let key = sender.identifier?.rawValue else { return }
        UserDefaults.standard.set(sender.state == .on, forKey: key)
        if diskScopeSettings.contains(where: { $0.0 == key }) {
            searchJob?.cancel(); fileSearchWorkItem?.cancel(); searchGeneration += 1
            localIndex.stop()
            indexSources = []; indexedCount = 0; indexStatus = "正在更新文件清单…"; isIndexingFiles = true
            localIndex = DiskSearchIndex()
            connectFileIndex()
        }
        updateFooter(); performSearch()
    }

    @objc private func showCoverage() {
        let alert = NSAlert()
        alert.messageText = "全盘搜索覆盖范围"
        let scroll = NSScrollView(frame: NSRect(x: 0, y: 0, width: 540, height: 360))
        scroll.hasVerticalScroller = true; scroll.borderType = .bezelBorder
        let text = NSTextView(frame: scroll.bounds)
        text.isEditable = false; text.isSelectable = true; text.font = .systemFont(ofSize: 12)
        text.isVerticallyResizable = true; text.autoresizingMask = [.width]
        text.textContainer?.widthTracksTextView = true
        text.string = localIndex.coverageText
        scroll.documentView = text; alert.accessoryView = scroll
        alert.addButton(withTitle: "关闭"); alert.runModal()
    }
    @objc private func openDiskPrivacy() {
        NSWorkspace.shared.open(URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles")!)
    }

    @objc private func rebuildIndex() {
        settingsIndexLabel.stringValue = "已安排重新扫描，期间仍可搜索现有清单"
        localIndex.refresh()
    }

    deinit {
        if let quickLookKeyMonitor { NSEvent.removeMonitor(quickLookKeyMonitor) }
    }

    override func viewDidLayout() {
        super.viewDidLayout()
        let width = scrollView.contentSize.width
        let height = max(scrollView.contentSize.height, CGFloat(results.count) * (tableView.rowHeight + tableView.intercellSpacing.height))
        tableView.frame = NSRect(x: 0, y: 0, width: width, height: height)
        tableView.tableColumns.first?.width = width
    }

    override func acceptsPreviewPanelControl(_ panel: QLPreviewPanel!) -> Bool { true }

    override func beginPreviewPanelControl(_ panel: QLPreviewPanel!) {
        panel.dataSource = self
    }

    override func endPreviewPanelControl(_ panel: QLPreviewPanel!) {
        panel.dataSource = nil
    }

    func numberOfPreviewItems(in panel: QLPreviewPanel!) -> Int {
        previewedURL == nil ? 0 : 1
    }

    func previewPanel(_ panel: QLPreviewPanel!, previewItemAt index: Int) -> QLPreviewItem! {
        previewedURL as NSURL?
    }

    private func selectedPreviewURL() -> URL? {
        let row = tableView.selectedRow >= 0 ? tableView.selectedRow : 0
        guard results.indices.contains(row),
              spaceQuickLookEligible(query: searchField.stringValue, kind: results[row].kind)
        else { return nil }
        return results[row].url
    }

    private func toggleQuickLook() {
        guard let url = selectedPreviewURL(), let panel = QLPreviewPanel.shared() else { return }
        if panel.isVisible {
            closeQuickLook()
            return
        }
        previewedURL = url
        panel.updateController()
        panel.reloadData()
        panel.currentPreviewItemIndex = 0
        panel.makeKeyAndOrderFront(nil)
    }

    private func handleKey(_ event: NSEvent, previewVisible: Bool) -> Bool {
        let editor = searchField.currentEditor() as? NSTextView
        guard editor?.hasMarkedText() != true else { return false }
        let flags = event.modifierFlags.intersection([.command, .option, .control, .shift])
        if isFinderRevealShortcut(keyCode: event.keyCode, modifiers: event.modifierFlags) {
            revealSelectedInFinder(); return true
        }
        if flags == .command || flags == [.command, .option] {
            if flags == .command, let key = event.charactersIgnoringModifiers, let digit = Int(key), (0...9).contains(digit) {
                categoryBar.selectedSegment = digit == 0 ? 9 : digit - 1; categoryChanged(); return true
            }
            switch event.charactersIgnoringModifiers?.lowercased() {
            case "c":
                if flags == .command && (editor?.selectedRange().length ?? 0) > 0 { return false }
                if flags.contains(.option) { copySelectedName() } else { copySelectedPath() }
                return true
            case "," where flags == .command: showSettings(); return true
            case "y" where flags == .command: previewSelected(); return true
            case "/" where flags == .command: showSearchHelp(); return true
            default: return false
            }
        }
        guard flags.isEmpty else { return false }
        switch Int(event.keyCode) {
        case kVK_DownArrow: moveSelection(by: 1); return true
        case kVK_UpArrow: moveSelection(by: -1); return true
        case kVK_Space where settingEnabled("previewWithSpace") && browsingResults && selectedPreviewURL() != nil:
            toggleQuickLook(); return true
        case kVK_Escape where previewVisible: closeQuickLook(); return true
        default: return false
        }
    }

    private func updateFooter() {
        if selectedCategory == .aiTopic {
            footerLabel.stringValue = "↩ 打开话题   ⌘C 复制链接或摘要   ⌥⌘C 复制标题   ⌘0 AI 话题"
            return
        }
        footerLabel.stringValue = "↑↓ 选择   \(browsingResults && settingEnabled("previewWithSpace") ? "Space" : "⌘Y") 预览   ⌘C 拷贝路径和文件   ⌥⌘C 名称   ↩ 打开   ⌘↩ 访达"
    }
    @objc private func previewSelected() { toggleQuickLook() }
    @objc private func copySelectedPath() { copySelected(nameOnly: false) }
    @objc private func copySelectedName() { copySelected(nameOnly: true) }
    private func copySelected(nameOnly: Bool) {
        let row = tableView.selectedRow
        guard results.indices.contains(row) else { return }
        if let topic = results[row].topic {
            let text = nameOnly ? topic.title : (topic.link?.absoluteString ?? [topic.title, topic.excerpt].joined(separator: "\n"))
            NSPasteboard.general.clearContents(); NSPasteboard.general.setString(text, forType: .string)
            statusLabel.stringValue = "已复制话题" + (nameOnly ? "标题" : (topic.link == nil ? "摘要" : "链接"))
            return
        }
        guard results[row].url.isFileURL, results[row].kind != .fileType else { return }
        let url = results[row].url
        copyFileURL(url, to: .general, nameOnly: nameOnly)
        statusLabel.stringValue = "已拷贝：" + (nameOnly ? url.lastPathComponent : url.path)
    }
    func tableViewSelectionDidChange(_ notification: Notification) {
        if !updatingResults { refreshPreview() }
    }
    private func refreshPreview() {
        guard QLPreviewPanel.sharedPreviewPanelExists(), let panel = QLPreviewPanel.shared(), panel.isVisible else { return }
        guard let url = selectedPreviewURL() else { closeQuickLook(); return }
        previewedURL = url
        panel.reloadData()
    }

    func closeQuickLook() {
        if QLPreviewPanel.sharedPreviewPanelExists(), let panel = QLPreviewPanel.shared() {
            panel.orderOut(nil)
        }
        previewedURL = nil
    }

    func focusSearch() {
        browsingResults = false
        updateFooter()
        view.window?.makeFirstResponder(searchField)
        searchField.selectText(nil)
    }

    func showRecommendations(excluding bundleID: String?) {
        excludedRecommendationBundleID = bundleID
        clearSearch()
        guard !isRefreshingApplications, Date().timeIntervalSince(lastApplicationRefresh) >= 60 else { return }
        isRefreshingApplications = true
        DispatchQueue.global(qos: .utility).async { [weak self] in
            let refreshed = installedApplications()
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.applications = refreshed
                self.lastApplicationRefresh = Date()
                self.isRefreshingApplications = false
                if self.searchField.stringValue.isEmpty { self.updateResults() }
            }
        }
    }

    func refreshApplications() {
        guard !isRefreshingApplications else { return }
        isRefreshingApplications = true
        refreshFileIndex()
        searchQueue.async { [weak self] in
            let apps = installedApplications()
            DispatchQueue.main.async {
                guard let self else { return }
                self.applications = apps; self.isRefreshingApplications = false
                self.lastApplicationRefresh = Date(); self.updateResults()
            }
        }
    }

    func clearSearch() {
        searchGeneration += 1
        browsingResults = false
        updateFooter()
        isSearchingFiles = false; searchLimited = false
        closeQuickLook()
        searchField.stringValue = ""
        fileSearchWorkItem?.cancel()
        searchJob?.cancel()
        isSearchingHiddenConfigs = false
        fileResults = []; topicResults = []; totalFileMatches = 0; fileSearchMs = 0
        performSearch()
    }

    func numberOfRows(in tableView: NSTableView) -> Int { results.count }

    func tableView(_ tableView: NSTableView, pasteboardWriterForRow row: Int) -> NSPasteboardWriting? {
        guard results.indices.contains(row) else { return nil }
        switch results[row].kind {
        case .file, .folder:
            return results[row].url as NSURL
        default:
            return nil
        }
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        let identifier = NSUserInterfaceItemIdentifier("ResultCell")
        let cell = tableView.makeView(withIdentifier: identifier, owner: self) as? ResultCell ?? ResultCell()
        cell.identifier = identifier
        let item = results[row]
        cell.titleLabel.stringValue = item.title
        cell.subtitleLabel.stringValue = item.subtitle
        switch item.kind {
        case .aiTopic:
            cell.iconView.image = NSImage(systemSymbolName: "bubble.left.and.bubble.right.fill", accessibilityDescription: "AI 话题")
            cell.badgeLabel.stringValue = item.topic?.provider ?? "AI"
            cell.badgeLabel.textColor = .systemBlue
            cell.badgeLabel.backgroundColor = NSColor.systemBlue.withAlphaComponent(0.10)
        case .website:
            cell.iconView.image = NSWorkspace.shared.urlForApplication(withBundleIdentifier: "com.google.Chrome")
                .map { NSWorkspace.shared.icon(forFile: $0.path) }
                ?? NSImage(systemSymbolName: "globe", accessibilityDescription: "网站")
            cell.badgeLabel.stringValue = "网站"
            cell.badgeLabel.textColor = .systemBlue
            cell.badgeLabel.backgroundColor = NSColor.systemBlue.withAlphaComponent(0.10)
        case .fileType:
            cell.iconView.image = NSImage(systemSymbolName: "doc.text.magnifyingglass", accessibilityDescription: "文件类型")
                ?? NSImage(systemSymbolName: "doc", accessibilityDescription: "文件类型")
            cell.badgeLabel.stringValue = "类型"
            cell.badgeLabel.textColor = .systemTeal
            cell.badgeLabel.backgroundColor = NSColor.systemTeal.withAlphaComponent(0.10)
        case .recommendation:
            cell.iconView.image = NSWorkspace.shared.icon(forFile: item.url.path)
            cell.badgeLabel.stringValue = "推荐"
            cell.badgeLabel.textColor = .systemIndigo
            cell.badgeLabel.backgroundColor = NSColor.systemIndigo.withAlphaComponent(0.10)
        case .application:
            cell.iconView.image = NSWorkspace.shared.icon(forFile: item.url.path)
            cell.badgeLabel.stringValue = "应用"
            cell.badgeLabel.textColor = .secondaryLabelColor
            cell.badgeLabel.backgroundColor = NSColor.secondaryLabelColor.withAlphaComponent(0.08)
        case .file:
            cell.iconView.image = NSWorkspace.shared.icon(forFile: item.url.path)
            cell.badgeLabel.stringValue = "文件"
            cell.badgeLabel.textColor = .secondaryLabelColor
            cell.badgeLabel.backgroundColor = NSColor.secondaryLabelColor.withAlphaComponent(0.08)
        case .folder:
            cell.iconView.image = NSWorkspace.shared.icon(forFile: item.url.path)
            cell.badgeLabel.stringValue = "文件夹"
            cell.badgeLabel.textColor = .secondaryLabelColor
            cell.badgeLabel.backgroundColor = NSColor.secondaryLabelColor.withAlphaComponent(0.08)
        }
        return cell
    }

    func controlTextDidChange(_ obj: Notification) {
        browsingResults = false
        updateFooter()
        closeQuickLook()
        let input = normalizedSearchInput(searchField.stringValue)
        if input != searchField.stringValue {
            let selection = searchField.currentEditor()?.selectedRange
            searchField.stringValue = input
            if let selection { searchField.currentEditor()?.selectedRange = selection }
        }
        performSearch()
    }

    private func performSearch(preserveResults: Bool = false) {
        searchGeneration += 1
        fileSearchWorkItem?.cancel(); fileSearchWorkItem = nil
        searchJob?.cancel(); searchJob = nil
        if !preserveResults {
            launcherQuery = nil
            fileResults = []; topicResults = []; totalFileMatches = 0; fileSearchMs = 0
        }
        searchLimited = false
        let query = searchField.stringValue
        isSearchingHiddenConfigs = hiddenConfigQuery(query) != nil
        isSearchingFiles = selectedCategory == .aiTopic || (query != "." && (!query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || (selectedCategory != .all && selectedCategory != .application)))
        if !preserveResults || !isSearchingFiles { updateResults() }
        guard isSearchingFiles else { return }
        let job = SearchJob(), generation = searchGeneration, snapshot = indexSources
        let category = selectedCategory
        let sources = Set([(settingEnabled("aiCodex"), "Codex"), (settingEnabled("aiClaude"), "Claude")].filter { $0.0 }.map { $0.1 })
        searchJob = job
        let workItem = DispatchWorkItem { [weak self] in
            guard !job.cancelled else { return }
            guard let self else { return }
            if category != .aiTopic {
                self.searchFiles(query: query, generation: generation, sources: snapshot, job: job, category: category)
            }
            if category == .aiTopic || (category == .all && fileExtensionQuery(query) == nil && hiddenConfigQuery(query) == nil &&
                                       !Query.normalizePaste(query).contains("/") && !query.contains(":")) {
                let (topics, note) = self.topicCatalog.load(sources: sources, cancelled: { job.cancelled || job.overBudget })
                let matches = topics.filter { topicMatches($0, query: query) }
                guard !job.cancelled else { return }
                let items = Array(matches.prefix(category == .aiTopic ? 200 : 5)).map(\.searchItem)
                DispatchQueue.main.async { [weak self] in
                    guard let self, generation == self.searchGeneration, !job.cancelled else { return }
                    self.topicResults = items
                    self.topicStatus = note + (matches.count > 200 ? " · 显示最近 200 条，请缩小关键词" : "")
                    if category == .aiTopic { self.isSearchingFiles = false; self.searchLimited = job.limited }
                    self.updateResults()
                }
                if category == .aiTopic { return }
            }
        }
        fileSearchWorkItem = workItem
        searchQueue.asyncAfter(deadline: .now() + 0.15, execute: workItem)
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy commandSelector: Selector) -> Bool {
        switch commandSelector {
        case #selector(NSResponder.moveDown(_:)):
            moveSelection(by: 1)
            return true
        case #selector(NSResponder.moveUp(_:)):
            moveSelection(by: -1)
            return true
        case #selector(NSResponder.insertNewline(_:)):
            openSelected()
            return true
        case #selector(NSResponder.cancelOperation(_:)):
            if searchField.stringValue.isEmpty { view.window?.orderOut(nil) } else { clearSearch() }
            return true
        default:
            return false
        }
    }

    private func moveSelection(by offset: Int) {
        browsingResults = true
        updateFooter()
        guard !results.isEmpty else { return }
        let current = tableView.selectedRow < 0 ? (offset > 0 ? -1 : 0) : tableView.selectedRow
        let next = min(max(current + offset, 0), results.count - 1)
        tableView.selectRowIndexes(IndexSet(integer: next), byExtendingSelection: false)
        tableView.scrollRowToVisible(next)
    }

    @objc func openSelected() {
        guard !results.isEmpty else { return }
        let row = tableView.selectedRow >= 0 ? tableView.selectedRow : 0
        let item = results[row]
        closeQuickLook()
        if let topic = item.topic {
            if let link = topic.link, NSWorkspace.shared.urlForApplication(toOpen: link) != nil, NSWorkspace.shared.open(link) {
                view.window?.orderOut(nil)
            } else { showTopicSummary(topic) }
            return
        }
        if item.kind == .fileType {
            searchField.stringValue = item.title
            performSearch()
            return
        }
        if item.kind == .website {
            openWebsiteInChrome(item.url)
            view.window?.orderOut(nil)
            return
        }
        if NSEvent.modifierFlags.contains(.command) {
            revealSelectedInFinder()
            return
        } else {
            if NSWorkspace.shared.open(item.url), let key = launcherUseKey(url: item.url, kind: item.kind) { recordLauncherUse(key) }
        }
        view.window?.orderOut(nil)
    }

    private func showTopicSummary(_ topic: LocalAITopic) {
        let alert = NSAlert()
        alert.messageText = topic.title
        alert.informativeText = topic.provider + (topic.record == nil ? " · 原会话记录目前不可用，以下为本机保存的摘要" : " · 本机历史摘要")
        let scroll = NSScrollView(frame: NSRect(x: 0, y: 0, width: 460, height: 240))
        scroll.hasVerticalScroller = true; scroll.borderType = .bezelBorder
        let text = NSTextView(frame: scroll.bounds)
        text.isEditable = false; text.isSelectable = true; text.isVerticallyResizable = true
        text.autoresizingMask = [.width]; text.font = .systemFont(ofSize: 13)
        text.string = topic.excerpt.isEmpty ? "未保存摘要" : topic.excerpt
        text.textContainer?.widthTracksTextView = true
        scroll.documentView = text; alert.accessoryView = scroll
        alert.addButton(withTitle: "关闭")
        if topic.record != nil { alert.addButton(withTitle: "在访达中显示原记录") }
        if let window = view.window {
            alert.beginSheetModal(for: window) { response in
                if response == .alertSecondButtonReturn, let record = topic.record { NSWorkspace.shared.activateFileViewerSelecting([record]) }
            }
        }
    }

    @objc private func revealSelectedInFinder() {
        guard results.indices.contains(tableView.selectedRow) else { return }
        let item = results[tableView.selectedRow]
        switch item.kind {
        case .file, .folder, .application, .recommendation:
            closeQuickLook()
            NSWorkspace.shared.activateFileViewerSelecting([item.url])
            view.window?.orderOut(nil)
        default:
            return
        }
    }

    private func openWebsiteInChrome(_ url: URL) {
        // Only known bookmarks get a usage counter; pasted private URLs are never retained.
        let key = bookmarks.contains(where: { $0.url == url.absoluteString }) ? "web:" + url.absoluteString : nil
        guard let chrome = NSWorkspace.shared.urlForApplication(withBundleIdentifier: "com.google.Chrome") else {
            if NSWorkspace.shared.open(url), let key { recordLauncherUse(key) }; return
        }
        NSWorkspace.shared.open([url], withApplicationAt: chrome, configuration: NSWorkspace.OpenConfiguration()) { _, error in
            DispatchQueue.main.async {
                let opened = error == nil || NSWorkspace.shared.open(url)
                if opened, let key { recordLauncherUse(key) }
            }
        }
    }

    private func updateResults() {
        let selectedURL = results.indices.contains(tableView.selectedRow) ? results[tableView.selectedRow].url : nil
        let query = searchField.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        let reuseLauncher = launcherQuery == query && launcherCategory == selectedCategory
        launcherQuery = nil
        if query.isEmpty {
            websiteResults = favoriteWebsiteResults(bookmarks)
            let recommendations = recommendedApplications(applications, excluding: excludedRecommendationBundleID)
            let visibleApps = recommendations.isEmpty ? Array(applications.prefix(10)) : Array(recommendations.prefix(10))
            appResults = visibleApps.enumerated().map { index, app in
                SearchItem(
                    kind: recommendations.isEmpty ? .application : .recommendation,
                    title: app.name,
                    subtitle: recommendations.isEmpty ? app.url.path : recommendationSubtitle(app),
                    url: app.url,
                    score: index,
                    modifiedAt: app.lastUsedAt ?? .distantPast
                )
            }
            let fileStatus = indexStatus
            statusLabel.stringValue = recommendations.isEmpty
                ? "已找到 \(applications.count) 个应用 · \(fileStatus)"
                : "推荐打开 · 最近和常用优先 · \(fileStatus)"
        } else if hiddenConfigQuery(query) != nil {
            websiteResults = []
            appResults = []
            statusLabel.stringValue = isSearchingHiddenConfigs
                ? "正在统计隐藏配置活跃度…"
                : (fileResults.isEmpty ? "没有找到匹配的隐藏配置" : "隐藏配置 · \(fileResults.count) 项 · 近 30 天改动优先")
        } else if query == "." {
            websiteResults = []
            appResults = []
            fileResults = []
            statusLabel.stringValue = "选择文件类型 · 回车查看全部 · 最近修改优先"
        } else if let fileExtension = fileExtensionQuery(query) {
            websiteResults = []
            appResults = []
            if isSearchingFiles {
                statusLabel.stringValue = "正在查找所有 .\(fileExtension) 文件…"
            } else if fileResults.isEmpty {
                statusLabel.stringValue = "没有找到 .\(fileExtension) 文件"
            } else {
                statusLabel.stringValue = ".\(fileExtension) 文件 · \(fileResults.count) 个 · 最近修改优先"
            }
        } else {
            let directWebsite = directWebsiteResult(query: query)
            if !reuseLauncher {
                websiteResults = directWebsite.map { [$0] } ?? []
                websiteResults += bookmarkResults(query: query, bookmarks: bookmarks)
                    .filter { $0.url != directWebsite?.url }
                let parsed = fileQuery(query)
                appResults = applications.compactMap { app in
                    guard let score = applicationMatchScore(query: query, parsed: parsed, app: app) else { return nil }
                    return SearchItem(kind: .application, title: app.name, subtitle: app.url.path, url: app.url, score: score,
                                      modifiedAt: .distantPast, preferenceScore: appPreferenceScore(app))
                }
                .sorted {
                    if $0.score != $1.score { return $0.score < $1.score }
                    if $0.preferenceScore != $1.preferenceScore { return $0.preferenceScore > $1.preferenceScore }
                    return $0.title < $1.title
                }
                .prefix(selectedCategory == .application ? applications.count : 10)
                .map { $0 }
            }
            launcherQuery = query
            launcherCategory = selectedCategory
            statusLabel.stringValue = directWebsite != nil
                ? "网址已识别 · 回车用 Chrome 打开"
                : (!websiteResults.isEmpty
                ? "常用应用和网站优先 · 回车打开"
                : (fileResults.isEmpty && isIndexingFiles ? "正在整理常用文件…" : "应用优先 · 文件和文件夹直接检索")
                )
        }

        if hiddenConfigQuery(query) != nil {
            results = fileResults
        } else if selectedCategory == .application {
            results = appResults
        } else if query == "." {
            results = fileTypeSuggestions()
        } else if fileExtensionQuery(query) != nil {
            results = fileResults
        } else {
            results = query.isEmpty
                ? Array(appResults.prefix(websiteResults.isEmpty ? 10 : 6)) + websiteResults
                : prioritizedLauncherResults(websiteResults + Array(appResults.prefix(10))) + topicResults + Array(fileResults.prefix(200))
        }
        if selectedCategory != .aiTopic && !query.isEmpty && directWebsiteResult(query: query) == nil && hiddenConfigQuery(query) == nil && query != "." {
            let parsed = fileQuery(query)
            if !parsed.diagnostics.isEmpty {
                statusLabel.stringValue = "搜索条件写法有误 · 按 ⌘/ 查看示例"
            } else if fileResults.first?.score == -2 {
                results = fileResults + results.filter { item in !fileResults.contains(where: { $0.url == item.url }) }
                statusLabel.stringValue = "已识别本机路径 · 回车打开 · ⌘↩ 在访达显示"
            } else if results.count >= 200 && fileExtensionQuery(query) == nil {
                statusLabel.stringValue += " · 显示前 200 项，请缩小关键词"
            }
        }
        if selectedCategory == .aiTopic {
            results = topicResults
            statusLabel.stringValue = isSearchingFiles ? "正在读取本机话题…" : "AI 话题 · \(results.count) 项 · \(topicStatus)"
            if results.isEmpty && !isSearchingFiles && !query.isEmpty { statusLabel.stringValue += " · 未匹配到话题" }
        } else if selectedCategory != .all {
            if query.isEmpty && selectedCategory == .application {
                results = applications.map { SearchItem(kind: .application, title: $0.name, subtitle: $0.url.path,
                                                        url: $0.url, score: 0, modifiedAt: .distantPast) }
            } else if query.isEmpty {
                results = fileResults
                statusLabel.stringValue = "\(selectedCategory.rawValue) · 共 \(totalFileMatches) 项 · 显示最近 \(results.count) 项" + (isSearchingFiles ? " · 正在搜索…" : "")
            } else {
                results = results.filter {
                    selectedCategory.accepts(kind: $0.kind, url: $0.url) ||
                        ($0.kind == .fileType && selectedCategory.extensions.contains(String($0.title.dropFirst())))
                }
            }
            if !query.isEmpty || selectedCategory == .application {
                statusLabel.stringValue = "\(selectedCategory.rawValue) · \(results.count) 项" + (isSearchingFiles ? " · 正在搜索…" : "")
            }
            if results.isEmpty && !isSearchingFiles && !isIndexingFiles {
                statusLabel.stringValue += " · 没有匹配结果，可换分类或调整设置"
            }
        }
        if selectedCategory != .aiTopic && !query.isEmpty && !fileQuery(query).diagnostics.isEmpty {
            statusLabel.stringValue = "搜索条件写法有误 · 按 ⌘/ 查看示例"
        }
        if selectedCategory != .aiTopic && !query.isEmpty && totalFileMatches > 0 && fileResults.first?.score != -2 {
            statusLabel.stringValue += " · 文件共 \(totalFileMatches) 项 · \(Int(fileSearchMs.rounded())) ms"
            if totalFileMatches > fileResults.count { statusLabel.stringValue += " · 显示前 \(fileResults.count) 项" }
        }
        if isSearchingFiles && selectedCategory == .all { statusLabel.stringValue += " · 正在搜索…" }
        if isIndexingFiles { statusLabel.stringValue += " · 全盘索引更新中" }
        if searchLimited { statusLabel.stringValue += " · 已显示部分结果，请缩小搜索范围" }
        updatingResults = true
        tableView.reloadData()
        view.needsLayout = true
        if !results.isEmpty {
            let row = selectedURL.flatMap { url in results.firstIndex { $0.url == url } } ?? 0
            tableView.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
        }
        updatingResults = false
        refreshPreview()
    }

    private func searchFiles(query: String, generation: Int, sources: [OilFindCore.SearchSource], job: SearchJob, category: SearchCategory) {
        let term = query.trimmingCharacters(in: .whitespacesAndNewlines)
        func publish(_ items: [SearchItem], total: Int? = nil, milliseconds: Double = 0) {
            guard !job.cancelled else { return }
            DispatchQueue.main.async { [weak self] in
                guard let self, generation == self.searchGeneration, !job.cancelled else { return }
                self.fileResults = items; self.totalFileMatches = total ?? items.count; self.fileSearchMs = milliseconds
                self.isSearchingFiles = false; self.isSearchingHiddenConfigs = false
                self.searchLimited = job.limited; self.updateResults()
            }
        }
        if category == .application { publish([]); return }
        if let hiddenQuery = hiddenConfigQuery(term) {
            publish(hiddenConfigResults(query: hiddenQuery, cancelled: { job.cancelled || job.overBudget })); return
        }
        if term.lowercased().hasPrefix("http://") || term.lowercased().hasPrefix("https://") { publish([]); return }
        if let exact = directPathResult(query: term, category: category) { publish([exact]); return }
        guard fileQuery(term).diagnostics.isEmpty else { publish([]); return }
        let ext = fileExtensionQuery(term)
        let normalized = ext.map { "ext:" + $0 } ?? Query.normalizePaste(term)
        let kind: UInt8? = category == .all ? nil : SearchCategory.allCases.firstIndex(of: category).map(UInt8.init)
        guard var page = searchDiskSources(normalized, sources: sources, kind: kind, modifiedFirst: ext != nil || term.isEmpty,
                                           limit: ext == nil ? 200 : 5000, extraExtensions: category.extensions, cancelled: { job.cancelled }) else {
            publish([]); return
        }
        var fallback = false
        if page.total == 0 && normalized.contains("/") && !normalized.contains("://") && fileQuery(term).clauses.count == 1 {
            let name = URL(fileURLWithPath: normalized).lastPathComponent
            if let candidates = searchDiskSources("", sources: sources, kind: kind, extraExtensions: category.extensions, exactName: name, cancelled: { job.cancelled }) {
                page = candidates; fallback = true
            }
        }
        let items = page.entries.compactMap { file -> SearchItem? in
            let url = URL(fileURLWithPath: file.path, isDirectory: file.kind == 1 || file.kind == 2)
            if file.kind == 2 && isInternalApplication(url) { return nil }
            let kind: ItemKind = file.kind == 1 ? .folder : (file.kind == 2 ? .application : .file)
            return SearchItem(kind: kind, title: file.name,
                subtitle: (fallback ? "本机同名候选 · " : "") + url.deletingLastPathComponent().path,
                url: url, score: 0, modifiedAt: file.modified)
        }
        publish(items, total: page.total, milliseconds: page.milliseconds)
    }

    private func refreshFileIndex() { localIndex.refresh() }
    func stopBackgroundWork() {
        fileSearchWorkItem?.cancel(); searchJob?.cancel(); localIndex.stop()
    }

}

private final class LauncherWindow: NSWindow {
    override var canBecomeKey: Bool { true }
}

private final class AppDelegate: NSObject, NSApplicationDelegate, NSWindowDelegate {
    private var window: LauncherWindow!
    private var controller: SearchViewController!
    private var statusItem: NSStatusItem!
    private var hotKey: EventHotKeyRef?
    private var hotKeyHandler: EventHandlerRef?
    private var eventTap: CFMachPort?
    private var eventTapSource: CFRunLoopSource?

    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.setActivationPolicy(.accessory)
        buildMainMenu()
        controller = SearchViewController()
        window = LauncherWindow(
            contentRect: NSRect(x: 0, y: 0, width: 760, height: 520),
            styleMask: [.titled, .closable, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        window.title = "秒搜"
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.isOpaque = false
        window.backgroundColor = .clear
        window.hasShadow = true
        window.isMovableByWindowBackground = true
        window.level = .floating
        window.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        window.contentViewController = controller
        window.setContentSize(NSSize(width: 760, height: 520))
        window.minSize = NSSize(width: 720, height: 420)
        window.delegate = self

        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
        statusItem.button?.image = NSImage(systemSymbolName: "magnifyingglass", accessibilityDescription: "打开秒搜")
        statusItem.button?.target = self
        statusItem.button?.action = #selector(toggleWindow)
        statusItem.button?.sendAction(on: [.leftMouseUp, .rightMouseUp])

        registerHotKey()
        installEventTap()
        showWindow()
    }

    private func buildMainMenu() {
        let mainMenu = NSMenu()
        let appItem = NSMenuItem()
        mainMenu.addItem(appItem)
        let appMenu = NSMenu()
        let settings = appMenu.addItem(withTitle: "设置…", action: #selector(showPreferences), keyEquivalent: ",")
        settings.target = self
        appMenu.addItem(.separator())
        appMenu.addItem(withTitle: "退出秒搜", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        appItem.submenu = appMenu

        let editItem = NSMenuItem(title: "编辑", action: nil, keyEquivalent: "")
        let editMenu = NSMenu(title: "编辑")
        editMenu.addItem(withTitle: "撤销", action: Selector(("undo:")), keyEquivalent: "z")
        let redoItem = editMenu.addItem(withTitle: "重做", action: Selector(("redo:")), keyEquivalent: "z")
        redoItem.keyEquivalentModifierMask = [.command, .shift]
        editMenu.addItem(.separator())
        editMenu.addItem(withTitle: "剪切", action: #selector(NSText.cut(_:)), keyEquivalent: "x")
        editMenu.addItem(withTitle: "复制", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        editMenu.addItem(withTitle: "粘贴", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        editMenu.addItem(withTitle: "全选", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
        editItem.submenu = editMenu
        mainMenu.addItem(editItem)
        NSApp.mainMenu = mainMenu
    }

    @objc private func showPreferences() { controller?.showSettings() }

    private func registerHotKey() {
        var eventType = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
        let callback: EventHandlerUPP = { _, _, userData in
            guard let userData else { return noErr }
            Unmanaged<AppDelegate>.fromOpaque(userData).takeUnretainedValue().toggleWindow()
            return noErr
        }
        InstallEventHandler(
            GetApplicationEventTarget(), callback, 1, &eventType,
            Unmanaged.passUnretained(self).toOpaque(), &hotKeyHandler
        )
        let identifier = EventHotKeyID(signature: 0x4D534F55, id: 1)
        RegisterEventHotKey(UInt32(kVK_Space), UInt32(cmdKey), identifier, GetApplicationEventTarget(), 0, &hotKey)
    }

    private func installEventTap() {
        let mask = CGEventMask((1 << CGEventType.keyDown.rawValue) | (1 << CGEventType.keyUp.rawValue))
        guard let tap = CGEvent.tapCreate(
            tap: .cgSessionEventTap,
            place: .headInsertEventTap,
            options: .defaultTap,
            eventsOfInterest: mask,
            callback: { _, type, event, userInfo -> Unmanaged<CGEvent>? in
                guard type == .keyDown else { return Unmanaged.passUnretained(event) }
                let flags = event.flags
                let isSpace = event.getIntegerValueField(.keyboardEventKeycode) == Int64(kVK_Space)
                let hasCommand = flags.contains(.maskCommand)
                let hasOther = flags.contains(.maskAlternate) || flags.contains(.maskShift) || flags.contains(.maskControl)
                let isRepeat = event.getIntegerValueField(.keyboardEventAutorepeat) != 0
                if isSpace && hasCommand && !hasOther && !isRepeat {
                    if let userInfo = userInfo {
                        Unmanaged<AppDelegate>.fromOpaque(userInfo).takeUnretainedValue().toggleWindow()
                    }
                    return nil
                }
                return Unmanaged.passUnretained(event)
            },
            userInfo: Unmanaged.passUnretained(self).toOpaque()
        ) else {
            let prompt = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true] as CFDictionary
            _ = AXIsProcessTrustedWithOptions(prompt)
            return
        }
        eventTap = tap
        if let source = CFMachPortCreateRunLoopSource(kCFAllocatorDefault, tap, 0) {
            eventTapSource = source
            CFRunLoopAddSource(CFRunLoopGetMain(), source, .commonModes)
        }
    }

    @objc private func toggleWindow() {
        if let event = NSApp.currentEvent, event.type == .rightMouseUp {
            let menu = NSMenu()
            menu.addItem(withTitle: "打开秒搜", action: #selector(showWindow), keyEquivalent: "")
            menu.addItem(withTitle: "重新扫描应用与文件", action: #selector(refreshApplications), keyEquivalent: "")
            menu.addItem(.separator())
            menu.addItem(withTitle: "退出", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "")
            statusItem.menu = menu
            statusItem.button?.performClick(nil)
            statusItem.menu = nil
        } else if window.isVisible {
            controller.closeQuickLook()
            window.orderOut(nil)
        } else {
            showWindow()
        }
    }

    @objc private func showWindow() {
        let previousBundleID = NSWorkspace.shared.frontmostApplication?.bundleIdentifier
        controller.showRecommendations(excluding: previousBundleID)
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
        positionWindowOnActiveScreen()
        controller.focusSearch()
    }

    private func positionWindowOnActiveScreen() {
        let screen = NSScreen.screens.first { $0.frame.origin == .zero } ?? NSScreen.main
        guard let frame = screen?.visibleFrame else { return }
        let origin = NSPoint(
            x: frame.midX - window.frame.width / 2,
            y: frame.midY - window.frame.height / 2 + frame.height * 0.08
        )
        window.setFrameOrigin(origin)
    }

    @objc private func refreshApplications() {
        controller.refreshApplications()
        showWindow()
    }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        controller.closeQuickLook()
        sender.orderOut(nil)
        return false
    }

    func applicationWillTerminate(_ notification: Notification) {
        controller.stopBackgroundWork()
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if flag {
            NSApp.activate(ignoringOtherApps: true)
            window.makeKeyAndOrderFront(nil)
        } else {
            showWindow()
        }
        return true
    }
}

private func runPathSearchSelfCheck() {
    let manager = FileManager.default
    let root = manager.temporaryDirectory.appendingPathComponent("miaosou-path-\(UUID().uuidString)")
    try! manager.createDirectory(at: root, withIntermediateDirectories: true)
    defer { try? manager.removeItem(at: root) }
    let file = root.appendingPathComponent("中文 空格 & 阅读.html")
    try! Data("<h1>test</h1>".utf8).write(to: file)
    let escaped = file.path.replacingOccurrences(of: " ", with: "\\ ").replacingOccurrences(of: "&", with: "\\&")
    let forms = [file.path, file.absoluteString, "\"\(file.path)\"", "'\(file.path)'", "<\(file.absoluteString)>",
                 escaped, file.path + ":12:3", file.absoluteString + "#L12", "[阅读](\(file.absoluteString))",
                 file.path.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed)!,
                 file.absoluteString.replacingOccurrences(of: "file:///", with: "file://localhost/"),
                 "vscode://file" + file.path + ":12:3", "\"\(file.path)\":12:3",
                 "[阅读](\(file.absoluteString)?line=12)", "'\(file.absoluteString)'", file.absoluteString + "?line=12&column=3"]
    for form in forms { precondition(directPathResult(query: form)?.url.path == file.path, "Path failed: \(form) -> \(Query.normalizePaste(form))") }
    for name in ["100%20real.html", "带#问?.html", "report.html:12", "百分%测试.html", "中。文.html"] {
        let url = root.appendingPathComponent(name)
        try! Data().write(to: url)
        precondition(directPathResult(query: url.path)?.url.path == url.path, "literal \(name)")
        precondition(directPathResult(query: url.absoluteString)?.url.path == url.path, "encoded \(name)")
    }
    precondition(directPathResult(query: "https://example.com/阅读.html") == nil)
    precondition(directPathResult(query: "file://other-host" + file.path) == nil)
    precondition(directPathResult(query: root.appendingPathComponent("missing.html").absoluteString) == nil)
    precondition(directPathResult(query: root.path)?.kind == .folder)
    precondition(directPathResult(query: file.path, category: .image) == nil)
    precondition(directWebsiteResult(query: "https://example.com/%E4%B8%AD?q=1")?.url.absoluteString == "https://example.com/%E4%B8%AD?q=1")
    precondition(normalizedSearchInput(file.path + "。") == file.path + "。")
    let today = Date()
    let fixtures = [
        IndexedFile(url: root.appendingPathComponent("文档报告.pdf"), name: "文档报告.pdf", modifiedAt: today, isDirectory: false, size: 2_000_000, pinyin: "wendangbaogao.pdf", initials: "wdbg.pdf"),
        IndexedFile(url: root.appendingPathComponent("old/文档报告.pdf"), name: "文档报告.pdf", modifiedAt: today.addingTimeInterval(-40 * 86400), isDirectory: false, size: 12_000_000),
        IndexedFile(url: root.appendingPathComponent("IMG_12.PNG"), name: "IMG_12.PNG", modifiedAt: today, isDirectory: false, size: 500),
        IndexedFile(url: root.appendingPathComponent("README.md"), name: "README.md", modifiedAt: today, isDirectory: false, size: 100),
        IndexedFile(url: root.appendingPathComponent("文档"), name: "文档", modifiedAt: today, isDirectory: true, size: 0, pinyin: "wendang", initials: "wd")
    ]
    func count(_ query: String) -> Int { directFileMatches(query: query, files: fixtures).count }
    precondition(count("wd") == 2 && count("wendang") == 2)
    precondition(count("文档 报告") == 2 && count("文档 不存在") == 0)
    precondition(count("README | IMG") == 2)
    precondition(count("文档 !old") == 2 && count("文档 !folder:") == 2, "exclusions: \(count("文档 !old")), \(count("文档 !folder:"))")
    precondition(count("*.png") == 1 && count("IMG_??.png") == 1 && count("IMG_?.png") == 0)
    precondition(count("ext:pdf;md") == 3 && count(".pdf") == 2)
    precondition(count("kind:image") == 1 && count("folder:") == 1 && count("file:") == 4)
    precondition(count("file:文档") == 2 && count("folder:文档") == 1)
    precondition(count("size:>10mb") == 1 && count("size:1mb..5mb") == 1)
    precondition(count("dm:today ext:pdf") == 1 && count("dm:yesterday") == 0)
    let literalParentheses = IndexedFile(url: root.appendingPathComponent("(draft).pdf"), name: "(draft).pdf", modifiedAt: today, isDirectory: false)
    precondition(directFileMatches(query: #"regex:\(draft\)"#, files: [literalParentheses]).count == 1)
    precondition(count(#""regex:^(README|IMG)_?""#) == 2)
    precondition(count("regex:^IMG_\\d+") == 1 && count("case:README") == 1 && count("case:readme") == 0)
    precondition(count("ext:pdf size:wrong") == 0 && count("regex:[") == 0 && count("size:5mb..1mb") == 0)
    precondition(count("dm:2026-02-31") == 0 && count("size:9999999999999999999999gb") == 0)
    precondition(count(root.path + "/old/ pdf") == 1)
    precondition(count(#"C:\Users\someone\Desktop\README.md"#) == 1)
    precondition(count(#"\\server\share\README.md"#) == 1)
    precondition(count("file:///C:/Users/someone/Desktop/README.md") == 1)
    precondition(count("./README.md") == 1)
    let many = (0..<205).map { IndexedFile(url: root.appendingPathComponent("file\($0).pdf"), name: "file\($0).pdf", modifiedAt: today, isDirectory: false) }
    precondition(directFileMatches(query: ".pdf", files: many).count == 205)
    precondition(directFileMatches(query: "file", files: many).count == 200)
    precondition(count(#"project\README.md"#) == 1)
    precondition(count("/a-moved-folder/README.md") == 1)
    precondition(directFileMatches(query: "kind:image", files: fixtures, category: .document).isEmpty)
    precondition(directFileMatches(query: "file:", files: fixtures, cancelled: { true }).isEmpty)
    let values = try! file.resourceValues(forKeys: [.isDirectoryKey, .contentModificationDateKey, .fileSizeKey])
    let indexed = indexedFile(url: file, values: values)
    precondition(indexed.size == 13 && indexed.pinyin?.contains("yuedu") == true)
    precondition(directFileMatches(query: "yuedu", files: [indexed]).first?.url == file)
    precondition(directFileMatches(query: file.absoluteString, files: [indexed]).first?.url == file)
    print("PASS: pasted paths, encoded Chinese, literals, Windows candidates, pinyin and all filename filters")
}

private func runLauncherPreferenceSelfCheck() {
    let suite = "com.tang.miaosou.favorites-test." + UUID().uuidString
    let defaults = UserDefaults(suiteName: suite)!
    defer { defaults.removePersistentDomain(forName: suite) }
    precondition(launcherUseBoost("app:test", defaults: defaults) == 0)
    recordLauncherUse("app:test", defaults: defaults); recordLauncherUse("app:test", defaults: defaults)
    precondition(defaults.dictionary(forKey: "launcherOpenCounts")?["app:test"] as? Int == 2)
    precondition(launcherUseBoost("app:test", defaults: defaults) > 0)
    for bad in ["javascript:alert(1)", "file:///tmp/test", "https://user:password@example.com", "https://example.com/ a"] { precondition(safeBookmarkURL(bad) == nil) }
    let base = Bookmark(title: "Base", url: "https://example.com/", keywords: ["base"])
    let personal = Bookmark(title: "Personal", url: base.url, keywords: ["extra"], priority: 80)
    let merged = mergedBookmarks([base], personal: [personal, Bookmark(title: "Bad", url: "javascript:bad", keywords: [])])
    precondition(merged.count == 1 && merged[0].title == "Base" && merged[0].keywords.contains("extra") && merged[0].priority == 80)
    let frequent = Bookmark(title: "Mailbox", url: "https://frequent.example/", keywords: ["mail"], priority: 90)
    let occasional = Bookmark(title: "Other mailbox", url: "https://other.example/", keywords: ["mail"], priority: 1)
    precondition(bookmarkResults(query: "mail", bookmarks: [occasional, frequent]).first?.url.absoluteString == frequent.url)
    let exact = Bookmark(title: "Mailbox", url: "https://exact.example/", keywords: [], priority: 0)
    let partial = Bookmark(title: "Mailbox tools", url: "https://partial.example/", keywords: [], priority: 100)
    precondition(bookmarkResults(query: "mailbox", bookmarks: [partial, exact]).first?.url.absoluteString == exact.url)
    precondition(bookmarkResults(query: "cloud google", bookmarks: [Bookmark(title: "Google Cloud", url: "https://cloud.example/", keywords: [])]).count == 1)
    precondition(bookmarkResults(query: "cloud unrelated", bookmarks: [base]).isEmpty)
    let web = SearchItem(kind: .website, title: "Site", subtitle: "", url: URL(string: base.url)!, score: 0, modifiedAt: .distantPast, preferenceScore: 10)
    let app = SearchItem(kind: .application, title: "App", subtitle: "", url: URL(fileURLWithPath: "/Applications/Test.app"), score: 0, modifiedAt: .distantPast, preferenceScore: 80)
    precondition(prioritizedLauncherResults([web, app]).first?.kind == .application)
    let direct = SearchItem(kind: .website, title: "Direct", subtitle: "", url: URL(string: base.url)!, score: -1, modifiedAt: .distantPast)
    precondition(prioritizedLauncherResults([app, direct]).first?.title == "Direct")
    let profileOnly = InstalledApplication(url: app.url, name: "Favorite", searchable: "Favorite", bundleID: "test.favorite", useCount: 0, lastUsedAt: nil, isRunning: false, personalPriority: 80)
    let historicallyUsed = InstalledApplication(url: URL(fileURLWithPath: "/Applications/Old.app"), name: "Old", searchable: "Old", bundleID: "test.old", useCount: 10_000, lastUsedAt: Date(), isRunning: true)
    precondition(recommendedApplications([historicallyUsed, profileOnly], excluding: nil).first?.bundleID == "test.favorite")
    precondition(recommendedApplications([profileOnly], excluding: nil).count == 1)
    precondition(recommendedApplications([profileOnly], excluding: "test.favorite").isEmpty)
    let unrelated = InstalledApplication(url: URL(fileURLWithPath: "/Applications/Forbidden.app"), name: "Forbidden.app", searchable: "Forbidden com.google.chrome.app.k", bundleID: "test.webapp", useCount: 0, lastUsedAt: nil, isRunning: false)
    precondition(applicationMatchScore(query: "grok", parsed: fileQuery("grok"), app: unrelated) == nil)
    let abbreviated = InstalledApplication(url: URL(fileURLWithPath: "/Applications/Shadowrocket.app"), name: "Shadowrocket", searchable: "Shadowrocket", bundleID: "test.shadow", useCount: 0, lastUsedAt: nil, isRunning: false)
    precondition(applicationMatchScore(query: "sr", parsed: fileQuery("sr"), app: abbreviated) != nil)
    precondition(!isInternalApplication(URL(fileURLWithPath: "/System/Library/CoreServices/Finder.app")))
    print("PASS: personal preferences, safe URL merge, multiword sites, relevance before affinity, local usage and current-app exclusion")
}

private func runSelfCheck(headless: Bool = false) {
    runLauncherPreferenceSelfCheck()
    precondition(isFinderRevealShortcut(keyCode: UInt16(kVK_Return), modifiers: .command))
    precondition(isFinderRevealShortcut(keyCode: UInt16(kVK_ANSI_KeypadEnter), modifiers: [.command, .numericPad]))
    precondition(!isFinderRevealShortcut(keyCode: UInt16(kVK_Return), modifiers: []))
    precondition(!isFinderRevealShortcut(keyCode: UInt16(kVK_Return), modifiers: [.command, .shift]))
    precondition(!isFinderRevealShortcut(keyCode: UInt16(kVK_Space), modifiers: .command))
    runPathSearchSelfCheck()
    precondition(Bundle.main.url(forResource: "AppIcon", withExtension: "icns") != nil)
    precondition(normalizedSearchInput("。pdf，md．docx＠pi") == ".pdf,md.docx@pi")
    precondition(hiddenConfigQuery("@") == "")
    precondition(hiddenConfigQuery("＠codex") == "codex")
    precondition(hiddenConfigQuery("codex") == nil)
    precondition(spaceQuickLookEligible(query: ".png", kind: .file))
    precondition(spaceQuickLookEligible(query: "@codex", kind: .folder))
    precondition(spaceQuickLookEligible(query: "project image", kind: .file))
    precondition(!spaceQuickLookEligible(query: ".png", kind: .application))
    precondition(normalized("Shadow Rocket") == "shadowrocket")
    precondition(fuzzyScore(query: "shadow", candidate: "Shadowrocket") == 10)
    precondition(fuzzyScore(query: "sr", candidate: "Shadowrocket") != nil)
    precondition(fileExtensionQuery(".PDF") == "pdf")
    precondition(fileExtensionQuery("。PDF") == "pdf")
    precondition(fileExtensionQuery(".") == nil)
    precondition(fileTypeSuggestions().first?.title == ".pdf")
    precondition(NSURL(fileURLWithPath: "/tmp/example.pdf").writableTypes(for: NSPasteboard.general).contains(.fileURL))
    precondition(isWithin("/Users/test", "/"))
    let sample = IndexedFile(url: URL(fileURLWithPath: "/tmp/基础检索.txt"), name: "基础检索.txt", modifiedAt: .distantPast, isDirectory: false)
    precondition(directFileMatches(query: "基础", files: [sample]).first?.title == "基础检索.txt")
    let now = Date()
    let recent = InstalledApplication(url: URL(fileURLWithPath: "/Recent.app"), name: "Recent", searchable: "Recent", bundleID: "test.recent", useCount: 5, lastUsedAt: now.addingTimeInterval(-3_600), isRunning: false)
    let stale = InstalledApplication(url: URL(fileURLWithPath: "/Stale.app"), name: "Stale", searchable: "Stale", bundleID: "test.stale", useCount: 50, lastUsedAt: now.addingTimeInterval(-120 * 86_400), isRunning: false)
    precondition(recommendedApplications([stale, recent], excluding: nil, now: now).first?.bundleID == "test.recent")
    let bookmarks = loadBookmarks()
    precondition(bookmarkResults(query: "X", bookmarks: bookmarks).first?.title == "X / Twitter")
    precondition(bookmarkResults(query: "黄雀", bookmarks: bookmarks).first?.title == "黄雀主站")
    precondition(directWebsiteResult(query: "https://example.com/path?q=1")?.url.absoluteString == "https://example.com/path?q=1")
    precondition(directWebsiteResult(query: "www.example.com")?.url.absoluteString == "https://www.example.com")
    precondition(directWebsiteResult(query: "report.pdf") == nil)
    precondition(directWebsiteResult(query: "file:///tmp/example") == nil)
    let hiddenFixture = FileManager.default.temporaryDirectory.appendingPathComponent("miaosou-hidden-\(UUID().uuidString)")
    let recentHidden = hiddenFixture.appendingPathComponent(".recent")
    let oldHidden = hiddenFixture.appendingPathComponent(".old")
    try? FileManager.default.createDirectory(at: recentHidden, withIntermediateDirectories: true)
    try? FileManager.default.createDirectory(at: oldHidden, withIntermediateDirectories: true)
    try? Data("recent".utf8).write(to: recentHidden.appendingPathComponent("settings.json"))
    let oldFile = oldHidden.appendingPathComponent("settings.json")
    try? Data("old".utf8).write(to: oldFile)
    try? FileManager.default.setAttributes([.modificationDate: now.addingTimeInterval(-40 * 86_400)], ofItemAtPath: oldFile.path)
    let hiddenResults = hiddenConfigResults(query: "", home: hiddenFixture, now: now)
    precondition(hiddenResults.first?.title == ".recent")
    precondition(hiddenConfigResults(query: "old", home: hiddenFixture, now: now).first?.title == ".old")
    try? FileManager.default.removeItem(at: hiddenFixture)
    let musicURL = URL(fileURLWithPath: "/System/Applications/Music.app")
    let musicFixture = InstalledApplication(url: musicURL, name: "音乐.app",
        searchable: applicationSearchTerms(url: musicURL, name: "音乐.app", bundleID: "com.apple.Music", bundle: nil),
        bundleID: "com.apple.Music", useCount: 0, lastUsedAt: nil, isRunning: false)
    for query in ["apple music", "Apple Music", "applemusic", "music apple", "音乐", "Music", "苹果音乐", "苹果 音乐", "music.app", "  apple   music  "] {
        precondition(applicationMatchScore(query: query, parsed: fileQuery(query), app: musicFixture) != nil, "application alias: " + query)
    }
    precondition(applicationMatchScore(query: "apple music", parsed: fileQuery("apple music"), app: musicFixture) == 0)
    precondition(applicationMatchScore(query: "Music", parsed: fileQuery("Music"), app: musicFixture) == 0)
    for query in ["apple calendar", "music nonexistent", "kind:folder", "https://music.apple.com"] {
        precondition(applicationMatchScore(query: query, parsed: fileQuery(query), app: musicFixture) == nil, "reject unrelated app query: " + query)
    }
    let apps = installedApplications()
    if FileManager.default.fileExists(atPath: "/Applications/Safari.app") {
        precondition(apps.contains { $0.url.path == "/Applications/Safari.app" })
    }
    for path in ["/System/Library/CoreServices/KeyboardAccessAgent.app",
                 "/System/Library/AssetsV2/update/Safari.app",
                 "/Users/test/Library/Daemon Containers/id/Placeholders-v6.noindex/Safari.app",
                 "/Applications/Example.app/Contents/Helper.app"] {
        precondition(isInternalApplication(URL(fileURLWithPath: path)))
    }
    for path in ["/Applications/Safari.app", "/System/Applications/Utilities/Terminal.app",
                 "/Users/test/Applications/Example.app"] {
        precondition(!isInternalApplication(URL(fileURLWithPath: path)))
    }
    if FileManager.default.fileExists(atPath: musicURL.path) {
        let music = apps.first { $0.url.path == musicURL.path }
        precondition(music != nil, "discover installed system Music application")
        for query in ["apple music", "Music", "音乐", "苹果音乐"] {
            precondition(applicationMatchScore(query: query, parsed: fileQuery(query), app: music!) != nil, "installed Music: " + query)
        }
    }
    let applicationCases = [
        ("/System/Applications/System Settings.app", ["system settings", "系统设置"]),
        ("/System/Applications/Calendar.app", ["apple calendar", "Calendar", "日历"]),
        ("/System/Applications/Notes.app", ["apple notes", "Notes", "备忘录"]),
        ("/Applications/Google Chrome.app", ["google chrome", "Chrome"]),
        ("/Applications/Safari.app", ["apple safari", "Safari"])
    ]
    for (path, queries) in applicationCases where FileManager.default.fileExists(atPath: path) {
        guard let app = apps.first(where: { $0.url.path == path }) else { preconditionFailure("missing installed app: " + path) }
        for query in queries { precondition(applicationMatchScore(query: query, parsed: fileQuery(query), app: app) != nil, "installed app query: " + query) }
    }
    if let shadowrocket = apps.first(where: { $0.url.path == "/Applications/Shadowrocket.app" }) {
        precondition(fuzzyScore(query: "小火箭", candidate: shadowrocket.searchable) != nil)
    }
    precondition(fuzzyScore(query: "小火箭", candidate: appAliases["com.liguangming.Shadowrocket"]!.joined(separator: " ")) != nil)
    let copyURL = URL(fileURLWithPath: "/tmp/中文 文件.md")
    if !headless {
        let board = NSPasteboard.withUniqueName()
        copyFileURL(copyURL, to: board)
        precondition(board.string(forType: .string) == copyURL.path)
        precondition(board.string(forType: .fileURL) == copyURL.absoluteString)
        copyFileURL(copyURL, to: board, nameOnly: true)
        precondition(board.string(forType: .string) == "中文 文件.md" && board.string(forType: .fileURL) == nil)
        board.releaseGlobally()
    } else { print("SKIP: macOS pasteboard service (headless)") }
    let cancelled = SearchJob(); cancelled.cancel()
    precondition(cancelled.cancelled)
    precondition(directFileMatches(query: "基础", files: [sample], cancelled: { true }).isEmpty)
    precondition(hiddenConfigResults(query: "", cancelled: { true }).isEmpty)
    precondition(isWithin("/a/b/c", "/a/b") && !isWithin("/a/bad", "/a/b"))
    let categoryFixtures: [(SearchCategory, String)] = [(.document, "方案.PDF"), (.image, "照片.HEIC"),
        (.video, "片段.mp4"), (.audio, "录音.wav"), (.code, "app.swift"), (.archive, "打包.zip")]
    for (category, name) in categoryFixtures {
        let url = URL(fileURLWithPath: "/tmp/" + name)
        precondition(category.accepts(kind: .file, url: url))
        precondition(!category.accepts(kind: .folder, url: url))
        precondition(!category.accepts(kind: .website, url: url))
    }
    precondition(SearchCategory.folder.accepts(kind: .folder, url: copyURL))
    precondition(SearchCategory.application.accepts(kind: .recommendation, url: copyURL))
    precondition(!SearchCategory.image.accepts(kind: .file, url: copyURL))
    for name in ["config.plist", "engine.mjs", "engine.cjs", "events.jsonl"] {
        precondition(SearchCategory.code.accepts(kind: .file, url: URL(fileURLWithPath: "/tmp/" + name)))
    }
    precondition(SearchCategory.document.accepts(kind: .file, url: URL(fileURLWithPath: "/tmp/capture.log")))
    precondition(SearchCategory.archive.accepts(kind: .file, url: URL(fileURLWithPath: "/tmp/install.pkg")))
    let competingFiles = (0..<30).map {
        IndexedFile(url: URL(fileURLWithPath: "/tmp/案例\($0).txt"), name: "案例\($0).txt", modifiedAt: .distantPast, isDirectory: false)
    } + [IndexedFile(url: URL(fileURLWithPath: "/tmp/案例.png"), name: "案例.png", modifiedAt: .distantPast, isDirectory: false)]
    precondition(directFileMatches(query: "案例", files: competingFiles, category: .image).map(\.title) == ["案例.png"])
    let suite = "com.tang.miaosou.self-check.\(UUID().uuidString)", defaults: UserDefaults
    defaults = UserDefaults(suiteName: suite)!
    defer { defaults.removePersistentDomain(forName: suite) }
    precondition(settingEnabled("previewWithSpace", defaults: defaults))
    defaults.set(false, forKey: "previewWithSpace")
    precondition(!settingEnabled("previewWithSpace", defaults: defaults))
    print("PASS: multilingual app names, multiword aliases, real Music discovery, categories and persistent settings")
    print("PASS: search, previews, names, cancellation and path boundaries")
}

// Runs only on an isolated tiny fixture, never indexes the user's disk.
private func runIndexSelfCheck() throws { try runDiskSelfCheck() }

private func runTopicSelfCheck() throws {
    let manager = FileManager.default
    let home = manager.temporaryDirectory.appendingPathComponent("miaosou-topics-\(UUID().uuidString)")
    let codex = home.appendingPathComponent(".codex"), claude = home.appendingPathComponent(".claude/projects/test")
    try manager.createDirectory(at: codex, withIntermediateDirectories: true)
    try manager.createDirectory(at: claude, withIntermediateDirectories: true)
    defer { try? manager.removeItem(at: home) }
    var db: OpaquePointer?
    precondition(sqlite3_open(codex.appendingPathComponent("state_5.sqlite").path, &db) == SQLITE_OK)
    let sql = """
    CREATE TABLE threads(id TEXT,title TEXT,name TEXT,first_user_message TEXT,preview TEXT,cwd TEXT,updated_at INTEGER,source TEXT);
    INSERT INTO threads VALUES('01234567-1234-4234-8234-123456789abc','Old title','秒搜设置','导航栏 图片','复制路径','/tmp/project',100,'cli');
    INSERT INTO threads VALUES('11234567-1234-4234-8234-123456789abc','内部任务','','子任务','','',90,'subagent');
    INSERT INTO threads VALUES('javascript:bad','无效链接','','无效','','',80,'cli');
    """
    precondition(sqlite3_exec(db, sql, nil, nil, nil) == SQLITE_OK)
    sqlite3_close(db)
    let index: [String: Any] = ["entries": [["sessionId": "21234567-1234-4234-8234-123456789abc", "firstPrompt": "Claude 历史内容", "projectPath": "/tmp/notes", "modified": "2026-10-20T12:00:00.000Z", "fullPath": "/missing/transcript.jsonl", "isSidechain": false]]]
    try JSONSerialization.data(withJSONObject: index).write(to: claude.appendingPathComponent("sessions-index.json"))
    let catalog = LocalAITopicCatalog(home: home)
    let (topics, _) = catalog.load(sources: ["Codex", "Claude"], cancelled: { false })
    precondition(topics.count == 2)
    let topic = topics.first { $0.provider == "Codex" }!
    precondition(topic.title == "秒搜设置" && topic.link?.absoluteString == "codex://threads/01234567-1234-4234-8234-123456789abc")
    precondition(topicMatches(topic, query: "图片 复制") && topicMatches(topic, query: "CODEX"))
    precondition(!topicMatches(topic, query: "图片 不存在的内容"))
    precondition(topics.first { $0.provider == "Claude" }?.record == nil)
    precondition(topics.first { $0.provider == "Claude" }!.searchItem.subtitle.contains("仅历史摘要"))
    precondition(catalog.load(sources: ["Claude"], cancelled: { false }).0.count == 1)
    precondition(catalog.load(sources: [], cancelled: { false }).0.isEmpty)
    precondition(topicLink(id: "javascript:bad", provider: "Codex") == nil)
    precondition(topicLink(id: topic.id, provider: "Claude") == nil)
    precondition(SearchCategory.aiTopic.accepts(kind: .aiTopic, url: topic.link!))
    precondition(!SearchCategory.document.accepts(kind: .aiTopic, url: topic.link!))
    print("PASS: read-only topic discovery, titles, keyword AND matching, source toggles, missing records and safe links")
}

if CommandLine.arguments.contains("--topic-self-check") {
    try runTopicSelfCheck()
    exit(0)
}
if CommandLine.arguments.contains("--topic-count") {
    let (topics, note) = LocalAITopicCatalog().load(sources: ["Codex", "Claude"], cancelled: { false })
    print(note)
    for provider in ["Codex", "Claude"] { print("\(provider): \(topics.filter { $0.provider == provider }.count)") }
    exit(0)
}

if CommandLine.arguments.contains("--index-self-check") {
    try runIndexSelfCheck()
    exit(0)
}

if CommandLine.arguments.contains("--headless-self-check") {
    runSelfCheck(headless: true)
    exit(0)
}

if CommandLine.arguments.contains("--self-check") {
    runSelfCheck()
    exit(0)
}

if CommandLine.arguments.contains("--index-check") {
    try runWholeDiskCheck()
    exit(0)
}

let app = NSApplication.shared
private let delegate = AppDelegate()
app.delegate = delegate
// NSApplication holds its delegate weakly; keep the window owner alive in optimized builds.
withExtendedLifetime(delegate) { app.run() }
