use crate::Error;
use std::hint::cold_path;
use std::ops::Range;

mod composite;
mod geo;
mod json;
mod scalar;
mod string;
#[cfg(test)]
mod tests;

pub use composite::*;
pub use geo::*;
pub use json::*;
pub use scalar::*;
pub use string::*;

/// Reads values by index. The index is local to the reader: an array's outer reader
/// indexes rows, while its element reader indexes the flattened values.
pub trait TryRead<'a>: Copy {
    type Item;

    /// Name to report in read errors.
    const NAME: &'static str;

    fn len(&self) -> usize;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// # Safety
    /// The caller must ensure `idx < self.len()`.
    unsafe fn try_read_unchecked(&self, idx: usize) -> crate::Result<Self::Item>;

    #[inline(always)]
    fn try_read(&self, idx: usize) -> crate::Result<Self::Item> {
        if idx >= self.len() {
            cold_path();
            return Err(Error::IndexOutOfBounds(idx, Self::NAME));
        }
        // SAFETY: the bounds check excludes `idx >= self.len()`.
        unsafe { self.try_read_unchecked(idx) }
    }
}

/// Constructs a reader over selected columns of one [`crate::ParsedBlock`].
///
/// Reading row `i` combines the values at row `i` of the selected columns.
pub trait FromBlock<'a>: TryRead<'a> {
    /// Finds the required columns by name and constructs their readers.
    fn from_block(block: &'a crate::ParsedBlock<'a>) -> crate::Result<Self>;

    /// Iterates the rows of `block`, or returns an error if the reader cannot cover them.
    #[inline(never)]
    fn rows(block: &'a crate::ParsedBlock<'a>) -> crate::Result<RowsIter<'a, Self>> {
        RowsIter::new(Self::from_block(block)?, block.num_rows)
    }

    /// Iterates rows in block order. If a reader cannot open a block, yields one
    /// error for that block and continues with the next.
    fn iter_blocks(blocks: &'a [crate::ParsedBlock<'a>]) -> BlocksRows<'a, Self> {
        BlocksRows {
            blocks: blocks.iter(),
            rows_iter: None,
        }
    }
}

/// Borrows contiguous column storage for a range of values. Use the slice to
/// process a batch without calling [`TryRead::try_read`] for each value.
pub trait ReadSlice<'a>: TryRead<'a> {
    type Elem;

    /// Returns the elements in `range`, or an error if the range falls outside the column.
    fn try_read_slice(&self, range: Range<usize>) -> crate::Result<&'a [Self::Elem]>;
}

/// Maps `Variant` discriminators to Rust enum variants for [`Variant`] and [`VariantNullable`].
///
/// Declare enum variants in ClickHouse's canonical type order. Each wire tag
/// identifies a variant by its position in that order.
pub trait FromVariant<'a>: Sized {
    /// One reader per variant, in discriminator order.
    type Readers: Copy;

    /// Builds the reader for variant `i` from `marks[i]`.
    fn from_marks(marks: &'a [crate::mark::Mark<'a>]) -> crate::Result<Self::Readers>;

    /// Reads `idx` from the reader at `discriminator` and wraps the value in that
    /// enum variant. `idx` counts only rows belonging to that variant.
    fn read(readers: &Self::Readers, discriminator: usize, idx: usize) -> crate::Result<Self>;
}

/// Selects the default reader for a Rust field type in a `#[derive(FromVariant)]` enum.
///
/// For example, `Text(&'a str)` uses [`Str`] to read a ClickHouse `String`.
/// Use `#[col(reader = ...)]` when the same Rust type represents a different
/// ClickHouse type, such as `FixedString`, `Enum8`, or `Enum16`.
pub trait Readable<'a>: Sized {
    type Reader: TryRead<'a, Item = Self> + TryFrom<&'a crate::mark::Mark<'a>, Error = Error>;
}

pub struct RowsIter<'a, R: TryRead<'a>> {
    reader: R,
    range: Range<usize>,
    _marker: std::marker::PhantomData<&'a ()>,
}

impl<'a, R: TryRead<'a>> RowsIter<'a, R> {
    // Checks the row range once to make `next` faster.
    #[inline]
    pub(crate) fn new(reader: R, num_rows: usize) -> crate::Result<Self> {
        let len = reader.len();
        if len < num_rows {
            cold_path();
            return Err(Error::CorruptedData(format!(
                "reader serves {len} rows, block has {num_rows}"
            )));
        }
        Ok(Self {
            reader,
            range: 0..num_rows,
            _marker: std::marker::PhantomData,
        })
    }
}

impl<'a, R: TryRead<'a>> Iterator for RowsIter<'a, R> {
    type Item = crate::Result<R::Item>;

    fn next(&mut self) -> Option<Self::Item> {
        let i = self.range.next()?;
        // SAFETY: `new` verified `range.end <= reader.len()`.
        Some(unsafe { self.reader.try_read_unchecked(i) })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.range.size_hint()
    }
}

impl<'a, R: TryRead<'a>> ExactSizeIterator for RowsIter<'a, R> {}

/// Flat row iterator over multiple blocks; see [`FromBlock::iter_blocks`].
pub struct BlocksRows<'a, R: FromBlock<'a>> {
    blocks: std::slice::Iter<'a, crate::ParsedBlock<'a>>,
    rows_iter: Option<RowsIter<'a, R>>,
}

impl<'a, R: FromBlock<'a>> Iterator for BlocksRows<'a, R> {
    type Item = crate::Result<R::Item>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(current) = &mut self.rows_iter
                && let Some(item) = current.next()
            {
                return Some(item);
            }
            let block = self.blocks.next()?;
            match R::rows(block) {
                Ok(rows) => self.rows_iter = Some(rows),
                Err(err) => {
                    cold_path();
                    return Some(Err(err));
                }
            }
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let mut lower = match &self.rows_iter {
            Some(it) => it.len(),
            None => 0,
        };
        let mut upper = lower;
        // A block contributes `num_rows` items if it opens, but one error if it doesn't.
        for block in self.blocks.clone() {
            lower += block.num_rows.min(1);
            upper += block.num_rows.max(1);
        }
        (lower, Some(upper))
    }
}
