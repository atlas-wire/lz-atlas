use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {static COUNT: Cell<Option<usize>> = const { Cell::new(None) };}

struct Counter;
#[global_allocator]
static ALLOCATOR: Counter = Counter;

unsafe impl GlobalAlloc for Counter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        COUNT.with(|count| {
            if let Some(n) = count.get() {
                count.set(Some(n + 1));
            }
        });
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}
pub fn begin() {
    COUNT.with(|c| c.set(Some(0)));
}
pub fn finish() -> usize {
    COUNT.with(|c| c.replace(None).unwrap())
}
