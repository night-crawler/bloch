#![expect(
    clippy::module_name_repetitions,
    reason = "writer traits keep the Writer suffix so callers can import them alongside readers"
)]

use std::borrow::Cow;
use std::io::{self, Write};

use crate::Result;
use crate::reader::{FromVariant, TryRead};

mod composite;
mod geo;
mod lc;
mod scalar;
mod string;
#[doc(hidden)]
pub mod table;
#[cfg(test)]
mod tests;

pub use composite::*;
pub use geo::*;
pub use lc::*;
pub use scalar::*;
pub use string::{Bytes, FixedBytes, FixedStr, Str};

/// Buffers one Native column. The block stores its type name separately from its
/// prefix and row data; a zero-row block stores only the column name and type.
pub trait ColumnWriter {
    fn type_name(&self) -> Cow<'static, str>;
    fn write_prefix(&self, out: &mut dyn Write) -> io::Result<()>;
    /// Number of bytes `write_prefix` emits.
    fn prefix_len(&self) -> usize;
    fn write_data(&self, out: &mut dyn Write) -> io::Result<()>;
    /// Number of bytes `write_data` emits, excluding the prefix.
    fn data_len(&self) -> usize;
    fn push_default(&mut self);
    /// Finishes any pending work before encoding the column.
    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
    fn reserve(&mut self, rows: usize);
    /// Clears the buffered rows and preserves the column's type parameters.
    fn clear(&mut self);
}

/// Appends Rust values without a source reader. Each call may borrow a different input.
pub trait ValueWriter: ColumnWriter {
    type Value<'a>: 'a;
    fn write(&mut self, value: Self::Value<'_>) -> Result<()>;

    /// Appends values in order. An error need not undo earlier writes.
    fn write_slice(&mut self, values: &[Self::Value<'_>]) -> Result<()>
    where
        for<'a> Self::Value<'a>: Copy,
    {
        for &value in values {
            self.write(value)?;
        }
        Ok(())
    }
}

/// Builds an empty writer with the reader's type parameters and accepts items from that reader type.
pub trait FromReader<'a, R: TryRead<'a>>: ColumnWriter {
    fn from_reader(reader: &R) -> Self;
    fn write_item(&mut self, item: R::Item) -> Result<()>;
}

/// The default writer for a reader type.
/// Pick another [`FromReader`] per column with `#[col(writer = ...)]`.
pub trait DefaultWriter<'a>: TryRead<'a> {
    type Writer: FromReader<'a, Self>;
}

/// Encodes one ClickHouse value at a time into a fixed number of bytes.
pub trait FixedWidth {
    type Value<'a>: 'a;

    fn type_name(&self) -> Cow<'static, str>;

    fn width(&self) -> usize;

    /// Appends one default value. The default implementation appends [`Self::width`] zero bytes.
    fn push_default(&self, data: &mut Vec<u8>) {
        data.resize(data.len() + self.width(), 0);
    }

    /// Appends exactly [`Self::width`] bytes, or fails without touching `data`.
    fn write(&self, value: Self::Value<'_>, data: &mut Vec<u8>) -> Result<()>;

    /// Appends values in order. An error need not undo earlier writes.
    fn write_slice(&self, values: &[Self::Value<'_>], data: &mut Vec<u8>) -> Result<()>
    where
        for<'a> Self::Value<'a>: Copy,
    {
        data.reserve(values.len() * self.width());
        for &value in values {
            self.write(value, data)?;
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct FixedWidthColumn<T: FixedWidth> {
    ty: T,
    data: Vec<u8>,
}

impl<T: FixedWidth> FixedWidthColumn<T> {
    pub const fn new(ty: T) -> Self {
        Self {
            ty,
            data: Vec::new(),
        }
    }

    pub fn with_capacity(ty: T, rows: usize) -> Self {
        let data = Vec::with_capacity(rows * ty.width());
        Self { ty, data }
    }

    pub const fn ty(&self) -> &T {
        &self.ty
    }
}

impl<T: FixedWidth> From<T> for FixedWidthColumn<T> {
    fn from(ty: T) -> Self {
        Self::new(ty)
    }
}

impl<T: FixedWidth> ColumnWriter for FixedWidthColumn<T> {
    fn type_name(&self) -> Cow<'static, str> {
        self.ty.type_name()
    }

    fn write_prefix(&self, _out: &mut dyn Write) -> io::Result<()> {
        Ok(())
    }

    fn prefix_len(&self) -> usize {
        0
    }

    fn write_data(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.data)
    }

    #[inline(always)]
    fn data_len(&self) -> usize {
        self.data.len()
    }

    fn push_default(&mut self) {
        self.ty.push_default(&mut self.data);
    }

    fn reserve(&mut self, rows: usize) {
        self.data.reserve(rows * self.ty.width());
    }

    fn clear(&mut self) {
        self.data.clear();
    }
}

impl<T: FixedWidth> ValueWriter for FixedWidthColumn<T> {
    type Value<'a> = T::Value<'a>;

    #[inline]
    fn write(&mut self, value: T::Value<'_>) -> Result<()> {
        self.ty.write(value, &mut self.data)
    }

    #[inline]
    fn write_slice(&mut self, values: &[Self::Value<'_>]) -> Result<()>
    where
        for<'a> Self::Value<'a>: Copy,
    {
        self.ty.write_slice(values, &mut self.data)
    }
}

/// The `*Writer` struct generated by `#[derive(WriteBlock)]` with a [`ColumnWriter`] per column.
pub trait RowWriter {
    const NUM_COLUMNS: usize;

    fn reserve(&mut self, rows: usize);
    fn clear(&mut self);
    /// Sum of every column's [`ColumnWriter::data_len`].
    fn data_len(&self) -> usize;
    /// Sum of every column's [`column_header_len`]. Pass the number of rows buffered in each column.
    fn header_len(&self, rows: usize) -> usize;
    fn flush(&mut self) -> Result<()>;
    /// Writes each column's name and type, followed by its prefix and data if `rows` is nonzero.
    /// Pass the number of rows buffered in each column.
    fn encode(&self, rows: usize, out: &mut dyn Write) -> io::Result<()>;
}

/// Appends a complete row to a block. `#[derive(WriteBlock)]` implements this trait for
/// both the reader's `FooItem` and the `FooRow` that accepts [`ValueWriter`] values.
pub trait Row: Sized {
    type Reader;
    type Writer: RowWriter;

    /// Creates an empty row writer with the reader's column type parameters.
    fn writer(reader: &Self::Reader) -> Self::Writer;

    /// Appends one value to every column. An error may leave a partial row.
    fn write(self, writer: &mut Self::Writer) -> Result<()>;
}

impl<A: RowWriter, B: RowWriter> RowWriter for (A, B) {
    const NUM_COLUMNS: usize = A::NUM_COLUMNS + B::NUM_COLUMNS;

    fn reserve(&mut self, rows: usize) {
        self.0.reserve(rows);
        self.1.reserve(rows);
    }

    fn clear(&mut self) {
        self.0.clear();
        self.1.clear();
    }

    #[inline(always)]
    fn data_len(&self) -> usize {
        self.0.data_len() + self.1.data_len()
    }

    fn header_len(&self, rows: usize) -> usize {
        self.0.header_len(rows) + self.1.header_len(rows)
    }

    fn flush(&mut self) -> Result<()> {
        self.0.flush()?;
        self.1.flush()
    }

    fn encode(&self, rows: usize, out: &mut dyn Write) -> io::Result<()> {
        self.0.encode(rows, out)?;
        self.1.encode(rows, out)
    }
}

impl<A: Row, B: Row> Row for (A, B) {
    type Reader = (A::Reader, B::Reader);
    type Writer = (A::Writer, B::Writer);

    fn writer(reader: &Self::Reader) -> Self::Writer {
        (A::writer(&reader.0), B::writer(&reader.1))
    }

    fn write(self, writer: &mut Self::Writer) -> Result<()> {
        self.0.write(&mut writer.0)?;
        self.1.write(&mut writer.1)
    }
}

/// Describes a `Variant` column without tying its writer to the lifetime of an input value.
pub trait VariantValue {
    /// Overrides the generated `Variant(..)` type name, for example with `Geometry`.
    const TYPE_NAME: Option<&'static str> = None;

    type Value<'a>: 'a;

    /// A tuple with one column writer per element.
    type Columns: ColumnWriter;

    /// One type name per element, in declaration order.
    fn type_names(columns: &Self::Columns) -> Vec<Cow<'static, str>>;
}

/// Writes an enum into a `Variant` column. Declare variants in ClickHouse type-name
/// order so their positions match the wire discriminators. Named types such as
/// `Geometry` use the order in their type definition.
pub trait IntoVariant<'a>: FromVariant<'a> {
    type Marker: VariantValue;

    fn columns(readers: &Self::Readers) -> <Self::Marker as VariantValue>::Columns;

    /// Appends the payload to its column and returns that column's zero-based discriminator.
    fn write(self, columns: &mut <Self::Marker as VariantValue>::Columns) -> Result<u8>;
}

pub fn encode_column(
    name: &str,
    writer: &dyn ColumnWriter,
    num_rows: usize,
    out: &mut dyn Write,
) -> io::Result<()> {
    let type_name = writer.type_name();
    write_string_to(name.as_bytes(), out)?;
    write_string_to(type_name.as_bytes(), out)?;
    if num_rows != 0 {
        writer.write_prefix(out)?;
        writer.write_data(out)?;
    }
    Ok(())
}

/// Number of bytes [`encode_column`] emits besides the column data: the name, the type name
/// and, if `num_rows` is nonzero, the prefix.
pub fn column_header_len(name: &str, writer: &dyn ColumnWriter, num_rows: usize) -> usize {
    let prefix_len = if num_rows == 0 {
        0
    } else {
        writer.prefix_len()
    };
    string_len(name.len()) + string_len(writer.type_name().len()) + prefix_len
}

pub(crate) const fn varuint_len(value: u64) -> usize {
    // A varuint carries 7 bits per byte and encodes zero as one byte.
    let bits = u64::BITS - value.leading_zeros();
    if bits == 0 {
        1
    } else {
        bits.div_ceil(7) as usize
    }
}

const fn string_len(len: usize) -> usize {
    varuint_len(len as u64) + len
}

pub(crate) const MAX_VARUINT_LEN: usize = 10;

pub(crate) const fn write_varuint_slice(mut value: u64, out: &mut [u8]) -> usize {
    let mut len = 0;
    while value >= 0x80 {
        out[len] = (value.to_le_bytes()[0] & 0x7f) | 0x80;
        value >>= 7;
        len += 1;
    }
    out[len] = value.to_le_bytes()[0];
    len + 1
}

pub(crate) fn write_varuint(value: u64, out: &mut Vec<u8>) {
    let mut buf = [0u8; MAX_VARUINT_LEN];
    let len = write_varuint_slice(value, &mut buf);
    out.extend_from_slice(&buf[..len]);
}

fn write_string(value: &[u8], out: &mut Vec<u8>) {
    write_varuint(value.len() as u64, out);
    out.extend_from_slice(value);
}

fn write_string_to(value: &[u8], out: &mut dyn Write) -> io::Result<()> {
    let mut buf = [0u8; MAX_VARUINT_LEN];
    let len = write_varuint_slice(value.len() as u64, &mut buf);
    out.write_all(&buf[..len])?;
    out.write_all(value)
}

fn write_le<T: Copy, const N: usize>(
    values: &[T],
    to_bytes: impl Fn(T) -> [u8; N],
    out: &mut dyn Write,
) -> io::Result<()> {
    const CHUNK: usize = 4096;
    let mut buf = [0u8; CHUNK];
    for chunk in values.chunks(CHUNK / N) {
        for (slot, value) in buf.as_chunks_mut::<N>().0.iter_mut().zip(chunk) {
            slot.copy_from_slice(&to_bytes(*value));
        }
        out.write_all(&buf[..chunk.len() * N])?;
    }
    Ok(())
}

fn write_full_width_le<T, const N: usize>(
    values: &[T],
    to_le_bytes: impl Fn(T) -> [u8; N],
    out: &mut dyn Write,
) -> io::Result<()>
where
    T: Copy + zerocopy::IntoBytes + zerocopy::Immutable,
{
    // On a little-endian target `values` already holds the bytes of the column, so we give that
    // memory to `out` in one call and keep `to_le_bytes` for big-endian targets. A closure that
    // narrows the value, for example a `u32` index to the two bytes of `UInt16`, would then write
    // two bytes per value on one target and four on the other. We reject such a closure at
    // compile time.
    const { assert!(N == size_of::<T>()) };
    if cfg!(target_endian = "little") {
        out.write_all(zerocopy::IntoBytes::as_bytes(values))
    } else {
        write_le(values, to_le_bytes, out)
    }
}

fn write_offsets(offsets: &[u64], out: &mut dyn Write) -> io::Result<()> {
    write_full_width_le(offsets, u64::to_le_bytes, out)
}

fn write_quoted(value: &str, out: &mut String) {
    out.push('\'');
    for c in value.chars() {
        if matches!(c, '\'' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('\'');
}
