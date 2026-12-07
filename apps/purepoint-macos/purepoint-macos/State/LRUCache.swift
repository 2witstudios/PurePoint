import Foundation

/// A small least-recently-used cache of reference values. Reading a key marks it as the most
/// recent; inserting past `capacity` evicts the oldest entry and hands it to `onEvict`.
@MainActor
final class LRUCache<Key: Hashable, Value: AnyObject> {
    let capacity: Int
    private var values: [Key: Value] = [:]
    /// Oldest first.
    private var order: [Key] = []
    private let onEvict: (Value) -> Void

    init(capacity: Int, onEvict: @escaping (Value) -> Void = { _ in }) {
        precondition(capacity > 0)
        self.capacity = capacity
        self.onEvict = onEvict
    }

    var count: Int { values.count }

    /// The cached value without changing its recency.
    func cachedValue(for key: Key) -> Value? { values[key] }

    /// The cached value for `key`, or a new one from `create`.
    func value(for key: Key, create: () -> Value) -> Value {
        if let cached = values[key] {
            if order.last != key, let index = order.firstIndex(of: key) {
                order.remove(at: index)
                order.append(key)
            }
            return cached
        }
        let created = create()
        values[key] = created
        order.append(key)
        while order.count > capacity {
            let oldest = order.removeFirst()
            if let evicted = values.removeValue(forKey: oldest) { onEvict(evicted) }
        }
        return created
    }
}
