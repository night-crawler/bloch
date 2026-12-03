use std::hint::cold_path;

use super::{Array, ArrayIter, F64, TryRead, Tuple};
use crate::error::Error;
use crate::mark::Mark;
use crate::{FromVariant, IntoVariant};

// Ring and LineString both wrap an array of points. We keep distinct types
// so the writer can emit the declared ClickHouse name.
macro_rules! geo {
    ($($name:ident($inner:ty) => $type_name:literal;)+) => {$(
        #[doc = concat!("Reads a `", $type_name, "` column through `", stringify!($inner), "`.")]
        #[derive(Clone, Copy)]
        pub struct $name<'a>(pub $inner);

        impl<'a> TryFrom<&'a Mark<'a>> for $name<'a> {
            type Error = Error;

            fn try_from(value: &'a Mark<'a>) -> Result<Self, Self::Error> {
                match <$inner>::try_from(value) {
                    Ok(inner) => Ok(Self(inner)),
                    Err(error) => {
                        cold_path();
                        Err(error)
                    }
                }
            }
        }

        impl<'a> TryRead<'a> for $name<'a> {
            type Item = <$inner as TryRead<'a>>::Item;

            const NAME: &'static str = $type_name;

            #[inline(always)]
            fn len(&self) -> usize {
                self.0.len()
            }

            #[inline(always)]
            unsafe fn try_read_unchecked(&self, idx: usize) -> crate::Result<Self::Item> {
                unsafe { self.0.try_read_unchecked(idx) }
            }
        }
    )+};
}

geo! {
    Point(Tuple<(F64<'a>, F64<'a>)>) => "Point";
    Ring(Array<'a, Point<'a>>) => "Ring";
    Polygon(Array<'a, Ring<'a>>) => "Polygon";
    MultiPolygon(Array<'a, Polygon<'a>>) => "MultiPolygon";
    LineString(Array<'a, Point<'a>>) => "LineString";
    MultiLineString(Array<'a, LineString<'a>>) => "MultiLineString";
    MultiPoint(Array<'a, Point<'a>>) => "MultiPoint";
}

/// One row of a `Geometry` column. Use this enum with [`Variant`](super::Variant)
/// or [`VariantNullable`](super::VariantNullable) to read ClickHouse's fixed geometry tags.
#[expect(
    clippy::large_enum_variant,
    reason = "readers are borrowed views; boxing would allocate per row"
)]
#[derive(FromVariant, IntoVariant)]
#[col(type_name = "Geometry")]
pub enum Geometry<'a> {
    #[col(reader = LineString<'a>)]
    LineString(ArrayIter<'a, Point<'a>>),
    #[col(reader = MultiLineString<'a>)]
    MultiLineString(ArrayIter<'a, LineString<'a>>),
    #[col(reader = MultiPolygon<'a>)]
    MultiPolygon(ArrayIter<'a, Polygon<'a>>),
    #[col(reader = Point<'a>)]
    Point((f64, f64)),
    #[col(reader = Polygon<'a>)]
    Polygon(ArrayIter<'a, Ring<'a>>),
    #[col(reader = Ring<'a>)]
    Ring(ArrayIter<'a, Point<'a>>),
    #[col(reader = MultiPoint<'a>)]
    MultiPoint(ArrayIter<'a, Point<'a>>),
}
