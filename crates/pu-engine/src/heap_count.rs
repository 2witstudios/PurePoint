//! The test binary's allocator: the system's, counting what the threads of a
//! [`Heap`]'s runtime hold. A load test runs the daemon on such a runtime and
//! its client outside it; only bytes on a socket pass between them, so what
//! is counted is the daemon's memory alone, whatever other tests do.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicIsize, Ordering};

struct Counting;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

thread_local! {
    static HEAP: Cell<Option<&'static Heap>> = const { Cell::new(None) };
}

/// Bytes held by one runtime's threads.
pub(crate) struct Heap {
    live: AtomicIsize,
    peak: AtomicIsize,
}

fn count(bytes: isize) {
    // A thread that is ending has nowhere to count.
    if let Ok(Some(heap)) = HEAP.try_with(Cell::get) {
        let live = heap.live.fetch_add(bytes, Ordering::Relaxed) + bytes;
        if bytes > 0 {
            heap.peak.fetch_max(live, Ordering::Relaxed);
        }
    }
}

// SAFETY: every call goes to the system's allocator unchanged; counting
// neither allocates nor touches the memory.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size() as isize);
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count(layout.size() as isize);
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        count(-(layout.size() as isize));
        unsafe { System.dealloc(at, layout) }
    }
    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count(size as isize - layout.size() as isize);
        unsafe { System.realloc(at, layout, size) }
    }
}

impl Heap {
    /// A runtime of `threads` workers whose memory is counted.
    pub(crate) fn runtime(threads: usize) -> (tokio::runtime::Runtime, &'static Self) {
        let heap: &'static Self = Box::leak(Box::new(Self {
            live: AtomicIsize::new(0),
            peak: AtomicIsize::new(0),
        }));
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(threads)
            .on_thread_start(move || HEAP.set(Some(heap)))
            .enable_all()
            .build()
            .unwrap();
        (runtime, heap)
    }

    pub(crate) fn live(&self) -> usize {
        self.live.load(Ordering::Relaxed).max(0) as usize
    }

    /// The most held since the last call.
    pub(crate) fn peak(&self) -> usize {
        let live = self.live.load(Ordering::Relaxed);
        self.peak.swap(live, Ordering::Relaxed).max(live).max(0) as usize
    }
}
