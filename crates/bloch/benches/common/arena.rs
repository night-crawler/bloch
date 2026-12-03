use std::alloc::{AllocError, Allocator, Layout};
use std::ptr::NonNull;

use bumpalo::Bump;

#[derive(Clone, Copy)]
pub struct Arena<'a>(pub &'a Bump);

// SAFETY: Bump gives each allocation disjoint storage with the requested size and
// alignment. While a vector borrows the arena, Rust prevents us from resetting or dropping it.
unsafe impl Allocator for Arena<'_> {
    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        self.0
            .try_alloc_layout(layout)
            .map(|ptr| NonNull::slice_from_raw_parts(ptr, layout.size()))
            .map_err(|_| AllocError)
    }

    // At the batch boundary every vector has dropped, so we can recycle its storage in one reset.
    unsafe fn deallocate(&self, _: NonNull<u8>, _: Layout) {}
}
