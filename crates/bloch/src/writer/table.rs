use std::borrow::Borrow as _;
use std::hash::{BuildHasher, Hash, Hasher as _};

use hashbrown::HashTable;
use hashbrown::hash_table::Entry;

use super::{FixedWidthColumn, LcColumn, LcKey, Str, string::ByteBuffer};
use crate::Result;

// Maps dictionary keys to zero-based slot indices for one LcColumn implementation.
pub trait Slots<Inner: LcColumn + ?Sized, S: BuildHasher + Default> {
    fn new(capacity: usize, nullable: bool) -> Self;
    fn clear(&mut self);
    fn dict_len(&self) -> usize;

    fn slot<V>(
        &mut self,
        inner: &mut Inner,
        value: V,
        write: impl FnOnce(&mut Inner, V) -> Result<()>,
    ) -> Result<u32>
    where
        V: LcKey<Owned = Inner::Key, Borrowed = Inner::Borrowed>;

    fn slots_for_slice<V>(
        &mut self,
        inner: &mut Inner,
        values: &[V],
        write: impl Fn(&mut Inner, V) -> Result<()>,
        on_slot: impl FnMut(u32),
    ) -> Result<()>
    where
        V: LcKey<Owned = Inner::Key, Borrowed = Inner::Borrowed>;
}

// Lookup table for Copy fixed-width columns (such as integers, floats, UUIDs, and timestamps).
// High-cardinality numeric columns (like stack frame addresses) miss often on fresh batches, so we
// use `HashTable::entry` to hash and probe once on a miss.
pub struct FixedWidth<K: Copy, S> {
    slots: HashTable<(K, u32)>,
    default_key: K,
    nullable: bool,
    hasher: S,
}

impl<K: Copy + Hash + Eq, S: BuildHasher + Default> FixedWidth<K, S> {
    fn with_capacity(capacity: usize, nullable: bool, default_key: K) -> Self {
        Self {
            slots: HashTable::with_capacity(capacity),
            default_key,
            nullable,
            hasher: S::default(),
        }
    }

    #[inline(always)]
    fn dict_len(&self) -> usize {
        if self.slots.is_empty() {
            1
        } else {
            self.slots.len() + usize::from(self.nullable)
        }
    }

    #[inline(always)]
    fn next_index(&self) -> usize {
        self.slots.len() + usize::from(self.nullable)
    }

    // We defer seeding slot zero until the first write so fresh writers with empty or all-NULL
    // columns stay unallocated.
    #[cold]
    #[inline(never)]
    fn seed_default(&mut self) {
        let hash = self.hasher.hash_one(self.default_key);
        self.slots
            .insert_unique(hash, (self.default_key, 0), |&(k, _)| {
                self.hasher.hash_one(k)
            });
    }

    #[inline(always)]
    fn ensure_seeded(&mut self) {
        if !self.nullable && self.slots.is_empty() {
            self.seed_default();
        }
    }

    #[inline(always)]
    fn lookup_or_insert<Inner, V>(
        &mut self,
        inner: &mut Inner,
        value: V,
        write: impl FnOnce(&mut Inner, V) -> Result<()>,
    ) -> Result<u32>
    where
        V: LcKey<Owned = K>,
    {
        let key = value.into_owned();
        let hash = self.hasher.hash_one(key);
        let next_index = self.next_index();
        match self
            .slots
            .entry(hash, |&(k, _)| k == key, |&(k, _)| self.hasher.hash_one(k))
        {
            Entry::Occupied(entry) => Ok(entry.get().1),
            Entry::Vacant(entry) => {
                let slot = u32::try_from(next_index)?;
                write(inner, value)?;
                entry.insert((key, slot));
                Ok(slot)
            }
        }
    }
}

impl<T: super::FixedWidth, S: BuildHasher + Default> Slots<FixedWidthColumn<T>, S>
    for FixedWidth<<T::Value<'static> as LcKey>::Owned, S>
where
    T::Value<'static>: LcKey,
    <T::Value<'static> as LcKey>::Owned: Copy,
{
    fn new(capacity: usize, nullable: bool) -> Self {
        Self::with_capacity(
            capacity,
            nullable,
            <FixedWidthColumn<T> as LcColumn>::default_key(),
        )
    }

    fn clear(&mut self) {
        self.slots.clear();
    }

    #[inline(always)]
    fn dict_len(&self) -> usize {
        Self::dict_len(self)
    }

    #[inline]
    fn slot<V>(
        &mut self,
        inner: &mut FixedWidthColumn<T>,
        value: V,
        write: impl FnOnce(&mut FixedWidthColumn<T>, V) -> Result<()>,
    ) -> Result<u32>
    where
        V: LcKey<
                Owned = <FixedWidthColumn<T> as LcColumn>::Key,
                Borrowed = <FixedWidthColumn<T> as LcColumn>::Borrowed,
            >,
    {
        self.ensure_seeded();
        self.lookup_or_insert(inner, value, write)
    }

    #[inline]
    fn slots_for_slice<V>(
        &mut self,
        inner: &mut FixedWidthColumn<T>,
        values: &[V],
        write: impl Fn(&mut FixedWidthColumn<T>, V) -> Result<()>,
        mut on_slot: impl FnMut(u32),
    ) -> Result<()>
    where
        V: LcKey<
                Owned = <FixedWidthColumn<T> as LcColumn>::Key,
                Borrowed = <FixedWidthColumn<T> as LcColumn>::Borrowed,
            >,
    {
        if values.is_empty() {
            return Ok(());
        }
        self.ensure_seeded();
        for &value in values {
            on_slot(self.lookup_or_insert(inner, value, &write)?);
        }
        Ok(())
    }
}

// Many LowCardinality string labels (such as "ok", "utf8", "active", or "us-east") fit in 8 bytes.
// If we read from the column buffer on every hit, short labels would pay an extra memory load. We
// pack bytes up to INLINE_LIMIT directly into `inline_or_offset` so hits resolve in a single
// register compare. Longer strings already live contiguously in the column buffer, so we store
// their byte offset there and keep one backing buffer per column.
#[derive(Clone, Copy)]
struct ByteSlot {
    inline_or_offset: u64,
    slot: u32,
    len: u32,
}

impl ByteSlot {
    const INLINE_LIMIT: usize = 8;

    const EMPTY: Self = Self {
        inline_or_offset: 0,
        slot: 0,
        len: 0,
    };

    #[inline(always)]
    fn from_inline(word: u64, len: usize, slot: u32) -> Result<Self> {
        Ok(Self {
            inline_or_offset: word,
            slot,
            len: u32::try_from(len)?,
        })
    }

    #[inline(always)]
    fn from_offset(offset: u64, len: usize, slot: u32) -> Result<Self> {
        Ok(Self {
            inline_or_offset: offset,
            slot,
            len: u32::try_from(len)?,
        })
    }

    #[inline(always)]
    const fn matches_inline(self, word: u64, len: usize) -> bool {
        self.len as usize == len && self.inline_or_offset == word
    }

    #[inline(always)]
    fn matches_buffered(self, bytes: &[u8], buffer: &[u8]) -> bool {
        let len = self.len as usize;
        if len != bytes.len() {
            return false;
        }
        eq_long_same_len(self.slice_from(buffer), bytes)
    }

    #[inline(always)]
    fn slice_from(self, buffer: &[u8]) -> &[u8] {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "column buffer offsets fit in usize"
        )]
        let start = self.inline_or_offset as usize;
        &buffer[start..start + self.len as usize]
    }

    #[inline(always)]
    fn rehash<S: BuildHasher>(self, hasher: &S, buffer: &[u8]) -> u64 {
        let len = self.len as usize;
        if len <= Self::INLINE_LIMIT {
            hash_short(hasher, self.inline_or_offset, len)
        } else {
            hash_long(hasher, self.slice_from(buffer))
        }
    }
}

// We pack any 0..=8 byte slice into one u64 with fixed-width overlapping reads so we avoid a byte
// loop. For a 6-byte string like "active", `..4` ("acti") and `2..6` ("tive") cover every byte in
// two u32 loads. For 1..=3 bytes ("a", "ok", "utc"), indices `0`, `len / 2`, and `len - 1` touch
// every byte with one branch. Paired with `bytes.len()`, equal packed words guarantee equal bytes.
#[inline(always)]
fn pack_short_bytes(bytes: &[u8]) -> u64 {
    let len = bytes.len();
    if len >= 4 {
        let lo = u32::from_ne_bytes(bytes[..4].try_into().unwrap());
        let hi = u32::from_ne_bytes(bytes[len - 4..].try_into().unwrap());
        u64::from(lo) | (u64::from(hi) << 32)
    } else if len == 0 {
        0
    } else {
        u64::from(bytes[0]) | (u64::from(bytes[len / 2]) << 8) | (u64::from(bytes[len - 1]) << 16)
    }
}

// Empty strings and NUL-only strings ("" vs "\0") both pack to word 0. We XOR the length into the
// word so they hash to separate buckets while keeping FxHasher on its single-multiply u64 path.
#[inline(always)]
fn hash_short<S: BuildHasher>(hasher: &S, word: u64, len: usize) -> u64 {
    let mut h = hasher.build_hasher();
    h.write_u64(word ^ (len as u64));
    h.finish()
}

#[inline(always)]
fn hash_long<S: BuildHasher>(hasher: &S, bytes: &[u8]) -> u64 {
    let mut h = hasher.build_hasher();
    h.write(bytes);
    h.finish()
}

// Standard `[u8]::eq` on dynamic lengths calls `libc::memcmp` through the PLT on every lookup.
// Many dictionary strings over 8 bytes (identifiers, paths, dotted names) fall in 9..=32 bytes, so
// we compare that range inline with two overlapping 8- or 16-byte integer loads and fall back to
// standard slice equality for longer values.
#[inline(always)]
fn eq_long_same_len(a: &[u8], b: &[u8]) -> bool {
    let len = a.len();
    if len <= 16 {
        let a0 = u64::from_ne_bytes(a[..8].try_into().unwrap());
        let b0 = u64::from_ne_bytes(b[..8].try_into().unwrap());
        let a1 = u64::from_ne_bytes(a[len - 8..].try_into().unwrap());
        let b1 = u64::from_ne_bytes(b[len - 8..].try_into().unwrap());
        return (a0 ^ b0) | (a1 ^ b1) == 0;
    }
    if len <= 32 {
        let a0 = u128::from_ne_bytes(a[..16].try_into().unwrap());
        let b0 = u128::from_ne_bytes(b[..16].try_into().unwrap());
        let a1 = u128::from_ne_bytes(a[len - 16..].try_into().unwrap());
        let b1 = u128::from_ne_bytes(b[len - 16..].try_into().unwrap());
        return (a0 ^ b0) | (a1 ^ b1) == 0;
    }
    a == b
}

// Lookup table for Str and Bytes dictionary columns. String columns typically repeat a small set
// of labels across millions of rows, so we split the hot `find` path from the cold `insert` path
// to keep the lookup loop compact.
pub struct Bytes<S> {
    slots: HashTable<ByteSlot>,
    nullable: bool,
    hasher: S,
}

impl<S: BuildHasher + Default> Bytes<S> {
    fn with_capacity(capacity: usize, nullable: bool) -> Self {
        Self {
            slots: HashTable::with_capacity(capacity),
            nullable,
            hasher: S::default(),
        }
    }

    #[inline(always)]
    fn dict_len(&self) -> usize {
        if self.slots.is_empty() {
            1
        } else {
            self.slots.len() + usize::from(self.nullable)
        }
    }

    #[inline(always)]
    fn next_slot(&self) -> Result<u32> {
        Ok(u32::try_from(
            self.slots.len() + usize::from(self.nullable),
        )?)
    }

    #[cold]
    #[inline(never)]
    fn seed_default(&mut self) {
        let hash = hash_short(&self.hasher, 0, 0);
        self.slots.insert_unique(hash, ByteSlot::EMPTY, |entry| {
            entry.rehash(&self.hasher, &[])
        });
    }

    #[inline(always)]
    fn ensure_seeded(&mut self) {
        if !self.nullable && self.slots.is_empty() {
            self.seed_default();
        }
    }

    #[inline(always)]
    fn lookup_or_insert<Inner: ByteBuffer, V>(
        &mut self,
        inner: &mut Inner,
        bytes: &[u8],
        value: V,
        write: impl FnOnce(&mut Inner, V) -> Result<()>,
    ) -> Result<u32> {
        let len = bytes.len();
        if len <= ByteSlot::INLINE_LIMIT {
            let word = pack_short_bytes(bytes);
            let hash = hash_short(&self.hasher, word, len);
            if let Some(entry) = self
                .slots
                .find(hash, |entry| entry.matches_inline(word, len))
            {
                return Ok(entry.slot);
            }
            self.insert(inner, hash, bytes, value, write)
        } else {
            let hash = hash_long(&self.hasher, bytes);
            let buffer = inner.as_bytes();
            if let Some(entry) = self
                .slots
                .find(hash, |entry| entry.matches_buffered(bytes, buffer))
            {
                return Ok(entry.slot);
            }
            self.insert(inner, hash, bytes, value, write)
        }
    }

    #[cold]
    #[inline(never)]
    fn insert<Inner: ByteBuffer, V>(
        &mut self,
        inner: &mut Inner,
        hash: u64,
        bytes: &[u8],
        value: V,
        write: impl FnOnce(&mut Inner, V) -> Result<()>,
    ) -> Result<u32> {
        let slot = self.next_slot()?;
        let len = bytes.len();
        let entry = if len <= ByteSlot::INLINE_LIMIT {
            let entry = ByteSlot::from_inline(pack_short_bytes(bytes), len, slot)?;
            write(inner, value)?;
            entry
        } else {
            write(inner, value)?;
            ByteSlot::from_offset(inner.trailing_offset(len), len, slot)?
        };
        let buffer = inner.as_bytes();
        self.slots.insert_unique(hash, entry, |existing| {
            existing.rehash(&self.hasher, buffer)
        });
        Ok(slot)
    }
}

impl<S: BuildHasher + Default> Slots<Str, S> for Bytes<S> {
    fn new(capacity: usize, nullable: bool) -> Self {
        Self::with_capacity(capacity, nullable)
    }

    fn clear(&mut self) {
        self.slots.clear();
    }

    #[inline(always)]
    fn dict_len(&self) -> usize {
        Self::dict_len(self)
    }

    #[inline]
    fn slot<V>(
        &mut self,
        inner: &mut Str,
        value: V,
        write: impl FnOnce(&mut Str, V) -> Result<()>,
    ) -> Result<u32>
    where
        V: LcKey<Owned = Box<str>, Borrowed = str>,
    {
        self.ensure_seeded();
        let borrowed = value.as_borrowed();
        let bytes = borrowed.borrow().as_bytes();
        self.lookup_or_insert(inner, bytes, value, write)
    }

    #[inline]
    fn slots_for_slice<V>(
        &mut self,
        inner: &mut Str,
        values: &[V],
        write: impl Fn(&mut Str, V) -> Result<()>,
        mut on_slot: impl FnMut(u32),
    ) -> Result<()>
    where
        V: LcKey<Owned = Box<str>, Borrowed = str>,
    {
        if values.is_empty() {
            return Ok(());
        }
        self.ensure_seeded();
        for &value in values {
            let borrowed = value.as_borrowed();
            let bytes = borrowed.borrow().as_bytes();
            on_slot(self.lookup_or_insert(inner, bytes, value, &write)?);
        }
        Ok(())
    }
}

impl<S: BuildHasher + Default> Slots<super::Bytes, S> for Bytes<S> {
    fn new(capacity: usize, nullable: bool) -> Self {
        Self::with_capacity(capacity, nullable)
    }

    fn clear(&mut self) {
        self.slots.clear();
    }

    #[inline(always)]
    fn dict_len(&self) -> usize {
        Self::dict_len(self)
    }

    #[inline]
    fn slot<V>(
        &mut self,
        inner: &mut super::Bytes,
        value: V,
        write: impl FnOnce(&mut super::Bytes, V) -> Result<()>,
    ) -> Result<u32>
    where
        V: LcKey<Owned = Box<[u8]>, Borrowed = [u8]>,
    {
        self.ensure_seeded();
        let borrowed = value.as_borrowed();
        let bytes = borrowed.borrow();
        self.lookup_or_insert(inner, bytes, value, write)
    }

    #[inline]
    fn slots_for_slice<V>(
        &mut self,
        inner: &mut super::Bytes,
        values: &[V],
        write: impl Fn(&mut super::Bytes, V) -> Result<()>,
        mut on_slot: impl FnMut(u32),
    ) -> Result<()>
    where
        V: LcKey<Owned = Box<[u8]>, Borrowed = [u8]>,
    {
        if values.is_empty() {
            return Ok(());
        }
        self.ensure_seeded();
        for &value in values {
            let borrowed = value.as_borrowed();
            let bytes = borrowed.borrow();
            on_slot(self.lookup_or_insert(inner, bytes, value, &write)?);
        }
        Ok(())
    }
}
