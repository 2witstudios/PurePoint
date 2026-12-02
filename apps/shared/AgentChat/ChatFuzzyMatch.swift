import Foundation

/// The command palette's ranking as a pure function (extracted from `CommandPalettePanel`), shared
/// by the palette and the chat composer's `/` and `@` menus.
///
/// A name that starts with the query ranks first, then a name that contains it, then other
/// searchable text that contains it, then (where allowed) the query's letters in order anywhere
/// in the text ("edst" matches "EditorState"). Case is ignored.
nonisolated enum ChatFuzzyMatch {
    static let prefixScore = 100
    static let nameScore = 50
    static let textScore = 10
    static let subsequenceScore = 5

    /// The score of one candidate, or nil when it does not match. An empty query matches all with 0.
    /// `subsequenceText` is where letters-in-order may match (default: `text`).
    static func score(
        query: String, name: String, text: String? = nil, allowSubsequence: Bool = true, subsequenceText: String? = nil
    ) -> Int? {
        let q = query.lowercased().trimmingCharacters(in: .whitespaces)
        guard !q.isEmpty else { return 0 }
        let name = name.lowercased()
        let text = (text ?? name).lowercased()
        if name.hasPrefix(q) { return prefixScore }
        if name.contains(q) { return nameScore }
        if text.contains(q) { return textScore }
        if allowSubsequence, isSubsequence(q, of: subsequenceText?.lowercased() ?? text) { return subsequenceScore }
        return nil
    }

    /// `q` appears in `text` in order, not necessarily contiguously.
    static func isSubsequence(_ q: String, of text: String) -> Bool {
        var it = text.makeIterator()
        return q.allSatisfy { ch in
            while let next = it.next() { if next == ch { return true } }
            return false
        }
    }

    /// The matching items, best first; equal scores keep their order. At most `limit` when given.
    /// Letters in order match only the name, so a short query does not match every description.
    static func rank<T>(
        _ items: [T], query: String, limit: Int? = nil, allowSubsequence: Bool = true,
        name: (T) -> String, text: (T) -> String
    ) -> [T] {
        let scored = items.enumerated().compactMap { index, item -> (Int, Int, T)? in
            let itemName = name(item)
            guard
                let s = score(
                    query: query, name: itemName, text: text(item), allowSubsequence: allowSubsequence,
                    subsequenceText: itemName)
            else { return nil }
            return (s, index, item)
        }
        let sorted = scored.sorted { $0.0 != $1.0 ? $0.0 > $1.0 : $0.1 < $1.1 }.map(\.2)
        guard let limit else { return sorted }
        return Array(sorted.prefix(limit))
    }
}
