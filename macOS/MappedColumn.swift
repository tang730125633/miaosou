import Darwin
import Foundation

/// Private file pages for the saved prefix, zero-filled pages for live appends.
/// Each column is independent. Its logical end may fall in the middle of a page.
/// Writes there are private and therefore cannot corrupt the next column.
final class MappedColumn {
    private let base: UnsafeMutableRawPointer
    private let length: Int
    let capacity: Int
    let address: UnsafeMutableRawPointer

    init?(fd: Int32, offset: Int, bytes: Int, capacity: Int) {
        let page = Int(getpagesize())
        guard bytes >= 4 * page, capacity >= bytes else { return nil }
        let delta = offset % page
        let length = delta + capacity
        guard let region = mmap(nil, length, PROT_READ | PROT_WRITE,
                                MAP_PRIVATE | MAP_ANON, -1, 0), region != MAP_FAILED else { return nil }
        // MAP_FIXED only replaces pages inside the mapping just reserved above.
        guard mmap(region, delta + bytes, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_FIXED,
                   fd, off_t(offset - delta)) == region else {
            munmap(region, length)
            return nil
        }
        self.base = region
        self.length = length
        self.capacity = capacity
        self.address = region.advanced(by: delta)
    }

    deinit { munmap(base, length) }
}

extension IndexStore {
    internal func releaseColumn(_ ptr: UnsafeMutableRawPointer) {
        if mappings.removeValue(forKey: ptr) == nil { free(ptr) }
    }

    /// Called before publication or under the store write lock. A failed mapping
    /// preserves the heap buffer. Legacy unaligned word columns use memcpy.
    internal func mapColumns(fd: Int32, start: Int, copying source: UnsafeRawPointer?) {
        var offset = start
        func bind<T>(_ ptr: inout UnsafeMutablePointer<T>, _ used: Int, _ reserved: Int) {
            let bytes = used * MemoryLayout<T>.stride
            defer { offset += bytes }
            if offset.isMultiple(of: MemoryLayout<T>.alignment),
               let mapping = MappedColumn(fd: fd, offset: offset, bytes: bytes,
                                          capacity: reserved * MemoryLayout<T>.stride) {
                releaseColumn(ptr)
                ptr = mapping.address.bindMemory(to: T.self, capacity: reserved)
                mappings[mapping.address] = mapping
            } else if let source, bytes > 0 {
                memcpy(ptr, source.advanced(by: offset), bytes)
            }
        }
        bind(&nameOff, count + 1, capacity + 1)
        bind(&parent, count, capacity)
        bind(&sizeC, count, capacity)
        bind(&mtime, count, capacity)
        bind(&flags, count, capacity)
        bind(&depth, count, capacity)
        bind(&kind, count, capacity)
        bind(&names, namesLen, namesCapacity)
        bind(&altOff, altCount + 1, altCapacity + 1)
        bind(&altOwner, altCount, altCapacity)
        bind(&altNames, altLen, altNamesCapacity)
    }
}
