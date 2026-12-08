use chrono::TimeDelta;
use chrono_tz::Tz;
use rust_decimal::Decimal;

use super::*;
use crate::mark::Mark;
use crate::mark::lc::Indices;
use crate::reader::{self, LcStr};
use crate::{
    BlockWriter, Error, FromBlock, ParsedBlock, WriteBlock, interval, parse::block::parse_single,
};

fn parse(bytes: &[u8]) -> ParsedBlock<'_> {
    let (rest, block) = parse_single(bytes).unwrap();
    assert!(rest.is_empty());
    block
}

fn encode<W: RowWriter>(mut writer: BlockWriter<W>) -> crate::Result<Vec<u8>> {
    let total_len = writer.total_len();
    let mut out = Vec::new();
    writer.encode(&mut out)?;
    assert_eq!(out.len(), total_len);
    Ok(out)
}

#[test]
fn varuint_len_matches_write_varuint() {
    for value in [0, 1, 0x7f, 0x80, 0x3fff, 0x4000, u64::MAX] {
        let mut bytes = Vec::new();
        write_varuint(value, &mut bytes);
        assert_eq!(varuint_len(value), bytes.len(), "value {value}");
    }
}

fn assert_same_values(expected: &ParsedBlock<'_>, actual: &ParsedBlock<'_>) {
    assert_eq!(expected.num_rows, actual.num_rows);
    for (name, actual_mark) in actual.col_names.iter().zip(&actual.markers) {
        let expected_mark = expected.mark(name).unwrap();
        assert_eq!(
            expected_mark.as_str(),
            actual_mark.as_str(),
            "column {name}"
        );
        for row in 0..expected.num_rows {
            assert_eq!(
                format!("{:?}", expected_mark.get(row).unwrap()),
                format!("{:?}", actual_mark.get(row).unwrap()),
                "column {name}, row {row}"
            );
        }
    }
}

fn round_trip<'a, R>(block: &'a ParsedBlock<'a>) -> Vec<u8>
where
    R: FromBlock<'a>,
    R::Item: Row<Reader = R>,
{
    let mut writer =
        BlockWriter::<<R::Item as Row>::Writer>::from_reader(&R::from_block(block).unwrap());
    writer.reserve(block.num_rows);
    for row in R::rows(block).unwrap() {
        writer.write(row.unwrap()).unwrap();
    }
    assert_eq!(writer.rows(), block.num_rows);
    encode(writer).unwrap()
}

fn single_column_block(name: &str, writer: &mut dyn ColumnWriter, rows: usize) -> Vec<u8> {
    let mut out = vec![1];
    write_varuint(rows as u64, &mut out);
    writer.flush().unwrap();
    let mut prefix = Vec::new();
    writer.write_prefix(&mut prefix).unwrap();
    assert_eq!(writer.prefix_len(), prefix.len(), "{}", type_name(writer));
    let mut data = Vec::new();
    writer.write_data(&mut data).unwrap();
    assert_eq!(writer.data_len(), data.len(), "{}", type_name(writer));
    encode_column(name, writer, rows, &mut out).unwrap();
    out
}

fn type_name(writer: &dyn ColumnWriter) -> String {
    writer.type_name().into_owned()
}

#[derive(FromBlock, WriteBlock, Copy, Clone)]
struct Sample<'a> {
    id: reader::U8<'a>,
    i: reader::I64<'a>,
    f: reader::F64<'a>,
    b: reader::Bool<'a>,
    s: reader::Str<'a>,
    fs: reader::FixedStr<'a>,
    lc: LcStr<'a>,
    ns: reader::Nullable<'a, reader::Str<'a>>,
    ni: reader::Nullable<'a, reader::I64<'a>>,
    alc: reader::Array<'a, LcStr<'a>>,
    an: reader::Array<'a, reader::Nullable<'a, reader::I32<'a>>>,
    m: reader::Map<'a, LcStr<'a>, LcStr<'a>>,
    ma: reader::Map<'a, reader::Str<'a>, reader::Array<'a, reader::U64<'a>>>,
    t: reader::Tuple<(reader::Str<'a>, reader::U8<'a>)>,
    at: reader::Array<'a, reader::Tuple<(LcStr<'a>, reader::I64<'a>)>>,
    aa: reader::Array<'a, reader::Array<'a, reader::U64<'a>>>,
}

#[test]
fn every_column_type_round_trips() {
    let source = parse(include_bytes!("../../testdata/writer_sample.native"));
    let encoded = round_trip::<Sample<'_>>(&source);
    assert_same_values(&source, &parse(&encoded));
}

#[test]
fn array_iter_values_preserve_empty_cells_and_reset_offsets() {
    let rows = [
        vec![String::from("a"), String::from("b"), String::from("a")],
        vec![],
        vec![String::from("b")],
    ];
    let mut writer = Array::new(Lc::<Str>::default());
    for row in &rows {
        writer.write_iter(row.iter().map(String::as_str)).unwrap();
    }
    let bytes = single_column_block("values", &mut writer, rows.len());
    let block = parse(&bytes);
    let reader = reader::Array::<LcStr<'_>>::try_from(&block.markers[0]).unwrap();
    for (i, expected) in rows.iter().enumerate() {
        assert_eq!(
            reader.try_read(i).unwrap().try_collect_vec().unwrap(),
            *expected
        );
    }

    writer.clear();
    writer.write_iter(["", "new"]).unwrap();
    let bytes = single_column_block("values", &mut writer, 1);
    let block = parse(&bytes);
    let reader = reader::Array::<LcStr<'_>>::try_from(&block.markers[0]).unwrap();
    assert_eq!(
        reader.try_read(0).unwrap().try_collect_vec().unwrap(),
        ["", "new"]
    );
}

#[test]
fn low_cardinality_slots_encode_like_values() {
    let rows: [&[&str]; 5] = [&["a", "", "b", "a"], &[], &["b"], &["c", "a"], &[""]];
    let mut by_value = Array::new(Lc::<Str>::default());
    let mut by_slot = Array::new(Lc::<Str>::default());
    for round in 0..2 {
        let mut slots = std::collections::HashMap::new();
        for row in rows {
            by_value.write(row).unwrap();
            by_slot
                .write_with(row, |names, &name| {
                    let slot = match slots.get(name) {
                        Some(&slot) => slot,
                        None => {
                            let slot = names.slot(name)?;
                            slots.insert(name, slot);
                            slot
                        }
                    };
                    names.push_slot(slot);
                    Ok(())
                })
                .unwrap();
        }
        assert_eq!(
            single_column_block("values", &mut by_slot, rows.len()),
            single_column_block("values", &mut by_value, rows.len()),
            "round {round}"
        );
        by_value.clear();
        by_slot.clear();
    }
}

#[test]
fn array_slice_lc_preserves_order_through_growth_and_clear() {
    let mut rows: Vec<Vec<u64>> = [0, 1, 7, 8, 15, 16, 31, 32, 33, 63, 64, 65]
        .into_iter()
        .map(|len| (0..len).map(|i| (i % 17) * 4096).collect())
        .collect();
    rows.push((0..65_537).collect());
    rows.push(vec![u64::MAX, 0, 65_536, u64::MAX]);
    let mut scalar = Array::new(Lc::<FixedWidthColumn<U64>>::default());
    let mut slice = Array::new(Lc::<FixedWidthColumn<U64>>::default());
    for rows in [rows, vec![vec![], vec![65_536, 0, u64::MAX, 65_536]]] {
        for row in &rows {
            scalar.write_iter(row.iter().copied()).unwrap();
            slice.write(row).unwrap();
        }
        let bytes = single_column_block("values", &mut slice, rows.len());
        assert_eq!(
            bytes,
            single_column_block("values", &mut scalar, rows.len())
        );
        let block = parse(&bytes);
        let reader =
            reader::Array::<reader::Lc<'_, reader::U64<'_>>>::try_from(&block.markers[0]).unwrap();
        for (i, expected) in rows.iter().enumerate() {
            assert_eq!(
                reader.try_read(i).unwrap().try_collect_vec().unwrap(),
                *expected
            );
        }
        scalar.clear();
        slice.clear();
    }
}

#[test]
fn array_slice_lc_float_keys_remain_bitwise_under_collisions() {
    #[derive(Default)]
    struct CollidingHasher;
    impl std::hash::Hasher for CollidingHasher {
        fn finish(&self) -> u64 {
            0
        }
        fn write(&mut self, _: &[u8]) {}
    }
    type Hasher = std::hash::BuildHasherDefault<CollidingHasher>;
    let mut writer = Array::new(Lc::<FixedWidthColumn<F64>, Hasher>::default());
    let mut bits: Vec<u64> = (0..128).collect();
    bits.extend([
        0x8000_0000_0000_0000,
        0x7ff8_0000_0000_0001,
        0x7ff8_0000_0000_0002,
    ]);
    bits.extend_from_within(..);
    let values: Vec<_> = bits.iter().copied().map(f64::from_bits).collect();
    writer.write(&values).unwrap();
    writer.write(&values).unwrap();
    let bytes = single_column_block("values", &mut writer, 2);
    let block = parse(&bytes);
    let reader =
        reader::Array::<reader::Lc<'_, reader::F64<'_>>>::try_from(&block.markers[0]).unwrap();
    for row in 0..2 {
        let actual: Vec<_> = reader
            .try_read(row)
            .unwrap()
            .map(|value| value.unwrap().to_bits())
            .collect();
        assert_eq!(actual, bits);
    }
}

#[test]
fn array_slice_lc_can_be_cleared_after_inner_write_error() {
    let mut writer = Array::new(Lc::<FixedWidthColumn<Usize>>::new(FixedWidthColumn::new(
        Usize { width: 1 },
    )));
    assert!(matches!(
        writer.write(&[7, 7, 256, 8]),
        Err(Error::ValueOutOfRange(..))
    ));
    writer.clear();
    writer.write(&[255, 0, 255]).unwrap();
    let bytes = single_column_block("values", &mut writer, 1);
    let block = parse(&bytes);
    let reader =
        reader::Array::<reader::Lc<'_, reader::U8<'_>>>::try_from(&block.markers[0]).unwrap();
    assert_eq!(
        reader.try_read(0).unwrap().try_collect_vec().unwrap(),
        [255, 0, 255]
    );
}

#[test]
fn fixed_width_array_slices_preserve_wide_values_and_empty_cells() {
    let values: Vec<u128> = (0..65).map(|i| (i << 96) | (u128::MAX - i)).collect();
    let mut writer = Array::new(FixedWidthColumn::<U128>::default());
    writer.write(&values).unwrap();
    writer.write(&[]).unwrap();
    writer.write(&values[..1]).unwrap();
    let bytes = single_column_block("values", &mut writer, 3);
    let block = parse(&bytes);
    let reader = reader::Array::<reader::U128<'_>>::try_from(&block.markers[0]).unwrap();
    for (i, expected) in [&values[..], &[], &values[..1]].into_iter().enumerate() {
        assert_eq!(
            reader.try_read(i).unwrap().try_collect_vec().unwrap(),
            expected
        );
    }
}

#[test]
fn fixed_width_slice_keeps_successful_prefix_on_conversion_error() {
    let mut writer = FixedWidthColumn::<Date>::default();
    let valid = chrono::NaiveDate::from_ymd_opt(1970, 1, 2).unwrap();
    let invalid = chrono::NaiveDate::from_ymd_opt(1969, 12, 31).unwrap();
    assert!(writer.write_slice(&[valid, invalid, valid]).is_err());
    let mut bytes = Vec::new();
    writer.write_data(&mut bytes).unwrap();
    assert_eq!(bytes, [1, 0]);
    writer.clear();
    writer.write_slice(&[valid, valid]).unwrap();
    bytes.clear();
    writer.write_data(&mut bytes).unwrap();
    assert_eq!(bytes, [1, 0, 1, 0]);
}

#[test]
fn fixed_width_slices_encode_like_single_values() {
    fn check<T>(values: &[T::Value<'static>])
    where
        T: FixedWidth + Default,
        for<'a> T::Value<'a>: Copy,
    {
        let mut single = FixedWidthColumn::<T>::default();
        for &value in values {
            single.write(value).unwrap();
        }
        let mut slice = FixedWidthColumn::<T>::default();
        slice.write_slice(values).unwrap();
        assert_eq!(slice.data, single.data, "{}", slice.type_name());
    }
    check::<Bool>(&[true, false, true]);
    check::<I8>(&[i8::MIN, -1, 0, i8::MAX]);
    check::<U8>(&[0, 1, u8::MAX]);
    check::<I16>(&[i16::MIN, -2, 0x0102]);
    check::<U16>(&[0x0102, u16::MAX]);
    check::<I32>(&[i32::MIN, -2, 0x0102_0304]);
    check::<U32>(&[0x0102_0304, u32::MAX]);
    check::<I64>(&[i64::MIN, -2, 0x0102_0304_0506_0708]);
    check::<U64>(&[0x0102_0304_0506_0708, u64::MAX]);
    check::<I128>(&[i128::MIN, -2, 1 << 100]);
    check::<U128>(&[1 << 100, u128::MAX]);
    check::<F32>(&[1.5, -0.0, f32::NAN]);
    check::<F64>(&[1.5, -0.0, f64::NAN]);
}

#[test]
fn encode_streams_into_a_compressing_writer() {
    use std::io::Read as _;

    let source = parse(include_bytes!("../../testdata/writer_sample.native"));
    let plain = round_trip::<Sample<'_>>(&source);

    let reader = Sample::from_block(&source).unwrap();
    let mut writer = BlockWriter::<<SampleItem<'_> as Row>::Writer>::from_reader(&reader);
    for row in Sample::rows(&source).unwrap() {
        writer.write(row.unwrap()).unwrap();
    }
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    writer.encode(&mut gz).unwrap();
    let compressed = gz.finish().unwrap();

    let mut inflated = Vec::new();
    flate2::read::GzDecoder::new(&compressed[..])
        .read_to_end(&mut inflated)
        .unwrap();
    assert_eq!(inflated, plain);
}

#[derive(crate::FromVariant, crate::IntoVariant)]
enum Payload<'a> {
    Array(reader::ArrayIter<'a, reader::I64<'a>>),
    Int(i64),
    Str(&'a str),
}

#[derive(FromBlock, WriteBlock, Copy, Clone)]
struct Sample2<'a> {
    i8: reader::I8<'a>,
    i16: reader::I16<'a>,
    i32: reader::I32<'a>,
    i128: reader::I128<'a>,
    i256: reader::I256<'a>,
    u16: reader::U16<'a>,
    u32: reader::U32<'a>,
    u128: reader::U128<'a>,
    u256: reader::U256<'a>,
    f32: reader::F32<'a>,
    bf16: reader::Bf16<'a>,
    uuid: reader::Uuid<'a>,
    ip4: reader::Ipv4<'a>,
    ip6: reader::Ipv6<'a>,
    d: reader::Date<'a>,
    d32: reader::Date32<'a>,
    dt_server: reader::DateTime<'a>,
    adt_tokyo: reader::Array<'a, reader::DateTime<'a>>,
    dt64: reader::DateTime64<'a>,
    dt64_berlin: reader::DateTime64<'a>,
    dt64_neg: reader::DateTime64<'a>,
    t: reader::Time<'a>,
    t64: reader::Time64<'a>,
    iday: reader::Interval<'a>,
    ims: reader::Interval<'a>,
    dec32: reader::Decimal32<'a>,
    dec64: reader::Decimal64<'a>,
    dec128: reader::Decimal128<'a>,
    e8: reader::Enum8<'a>,
    e16: reader::Enum16<'a>,
    lcn: reader::LcNullableStr<'a>,
    alcn: reader::Array<'a, reader::LcNullableStr<'a>>,
    v: reader::VariantNullable<'a, Payload<'a>>,
    nn: reader::Nullable<'a, reader::Nothing>,
    an: reader::Array<'a, reader::Nothing>,
    pt: reader::Point<'a>,
    ring: reader::Ring<'a>,
    poly: reader::Polygon<'a>,
    mpoly: reader::MultiPolygon<'a>,
    ls: reader::LineString<'a>,
    mls: reader::MultiLineString<'a>,
    usz: reader::Usize<'a>,
}

#[test]
fn parameterized_and_structural_types_round_trip() {
    let source = parse(include_bytes!("../../testdata/writer_sample2.native"));
    let encoded = round_trip::<Sample2<'_>>(&source);
    let output = parse(&encoded);
    assert_same_values(&source, &output);
    assert_eq!(round_trip::<Sample2<'_>>(&output), encoded);
}

#[derive(FromBlock, WriteBlock, Copy, Clone)]
struct EnumRow<'a> {
    e8: reader::Enum8<'a>,
    e16: reader::Enum16<'a>,
}

#[test]
fn enum_writer_owns_names_after_reader_and_rows_drop() {
    let (mut writer, expected) = {
        let data = include_bytes!("../../testdata/writer_sample2.native").to_vec();
        let source = parse(&data);
        let reader = EnumRow::from_block(&source).unwrap();
        let expected = EnumRow::rows(&source)
            .unwrap()
            .map(|row| {
                let row = row.unwrap();
                (row.e8.to_owned(), row.e16.to_owned())
            })
            .collect::<Vec<_>>();
        (BlockWriter::from_reader(&reader), expected)
    };
    for (e8, e16) in expected.clone() {
        writer.write(EnumRowItem { e8: &e8, e16: &e16 }).unwrap();
    }
    let data = encode(writer).unwrap();
    let block = parse(&data);
    let actual = EnumRow::rows(&block)
        .unwrap()
        .map(|row| {
            let row = row.unwrap();
            (row.e8.to_owned(), row.e16.to_owned())
        })
        .collect::<Vec<_>>();
    assert_eq!(
        actual, expected,
        "enum labels must survive their source buffers"
    );
}

#[derive(FromBlock, WriteBlock, Copy, Clone)]
struct GeometryRow<'a> {
    geo: reader::VariantNullable<'a, reader::Geometry<'a>>,
    arr: reader::Array<'a, reader::VariantNullable<'a, reader::Geometry<'a>>>,
}

#[test]
fn geometry_is_spelled_by_its_alias_and_keeps_fixed_discriminators() {
    let source = parse(include_bytes!("../../testdata/geometry_sample.native"));
    let encoded = round_trip::<GeometryRow<'_>>(&source);
    let output = parse(&encoded);
    for expected in [&b"\x03geo\x08Geometry"[..], b"\x03arr\x0fArray(Geometry)"] {
        assert!(encoded.windows(expected.len()).any(|w| w == expected));
    }
    assert_same_values(&source, &output);
    assert_eq!(round_trip::<GeometryRow<'_>>(&output), encoded);
}

#[derive(crate::FromVariant, crate::IntoVariant)]
enum Unsorted<'a> {
    Str(&'a str),
    Int(i64),
}

#[derive(FromBlock, WriteBlock, Copy, Clone)]
struct UnsortedRow<'a> {
    v: reader::Variant<'a, Unsorted<'a>>,
}

#[test]
#[should_panic(expected = "sorted by ClickHouse type name")]
fn variant_elements_must_be_declared_in_clickhouse_order() {
    encode(BlockWriter::<<UnsortedRowItem<'_> as Row>::Writer>::new()).unwrap();
}

#[derive(FromBlock, WriteBlock, Copy, Clone)]
struct LcRow<'a> {
    value: LcStr<'a>,
}

#[test]
fn low_cardinality_index_width_follows_dictionary_size() {
    let mut writer = BlockWriter::<<LcRowItem<'_> as Row>::Writer>::with_capacity(65_538);
    for (dictionary_size, width) in [(256, 1), (257, 2), (65_536, 2), (65_537, 4)] {
        writer.write(LcRowItem { value: "" }).unwrap();
        for index in 1..dictionary_size {
            let value = index.to_string();
            writer.write(LcRowItem { value: &value }).unwrap();
        }
        // A new allocation with the same contents must not widen the index at the threshold.
        writer
            .write(LcRowItem {
                value: &String::from("1"),
            })
            .unwrap();
        let mut overhead = vec![1];
        write_varuint(writer.rows() as u64, &mut overhead);
        write_string(b"value", &mut overhead);
        write_string(b"LowCardinality(String)", &mut overhead);
        // data_len excludes the 8-byte LowCardinality version prefix.
        let expected_len = overhead.len() + 8 + writer.data_len();
        assert_eq!(
            writer.total_len(),
            expected_len,
            "dictionary of {dictionary_size}"
        );
        let mut bytes = Vec::new();
        writer.encode(&mut bytes).unwrap();
        assert_eq!(bytes.len(), expected_len, "dictionary of {dictionary_size}");
        let block = parse(&bytes);
        let Mark::LowCardinality(lc) = &block.markers[0] else {
            panic!("not LowCardinality");
        };
        let actual_width = match lc.indices {
            Indices::U8(_) => 1,
            Indices::U16(_) => 2,
            Indices::U32(_) => 4,
            Indices::U64(_) => 8,
        };
        assert_eq!(actual_width, width, "dictionary of {dictionary_size}");
        let values: Vec<_> = LcRow::rows(&block)
            .unwrap()
            .map(|row| row.unwrap().value)
            .collect();
        assert_eq!(values.len(), dictionary_size + 1);
        assert_eq!(values[0], "");
        assert_eq!(
            values[dictionary_size - 1],
            (dictionary_size - 1).to_string()
        );
        assert_eq!(values[dictionary_size], "1");
    }
}

#[derive(FromBlock, WriteBlock, Copy, Clone)]
struct HashedLcRow<'a> {
    #[col(writer = Lc<Str, std::hash::RandomState>)]
    value: LcStr<'a>,
}

#[test]
fn low_cardinality_hasher_is_selectable() {
    let rows = ["b", "a", "b", ""];
    let mut fx = BlockWriter::<<LcRowItem<'_> as Row>::Writer>::new();
    let mut random = BlockWriter::<<HashedLcRowItem<'_> as Row>::Writer>::new();
    for value in rows {
        fx.write(LcRowItem { value }).unwrap();
        random.write(HashedLcRowItem { value }).unwrap();
    }
    assert_eq!(encode(fx).unwrap(), encode(random).unwrap());
}

type RandomLc<Inner> = Lc<Inner, std::hash::RandomState>;

#[derive(FromBlock, WriteBlock, Copy, Clone)]
struct CompositeHashedLcRow<'a> {
    #[col(writer = Array<RandomLc<Str>>)]
    tags: reader::Array<'a, LcStr<'a>>,
    #[col(writer = Array<RandomLc<FixedWidthColumn<U128>>>)]
    ids: reader::Array<'a, reader::Lc<'a, reader::U128<'a>>>,
    #[col(writer = Map<RandomLc<Str>, RandomLc<Str>>)]
    attrs: reader::Map<'a, LcStr<'a>, LcStr<'a>>,
    #[col(writer = (RandomLc<Str>, Nullable<FixedWidthColumn<U64>>))]
    pair: reader::Tuple<(LcStr<'a>, reader::Nullable<'a, reader::U64<'a>>)>,
}

#[derive(FromBlock, WriteBlock, Copy, Clone)]
struct CompositeDefaultLcRow<'a> {
    tags: reader::Array<'a, LcStr<'a>>,
    ids: reader::Array<'a, reader::Lc<'a, reader::U128<'a>>>,
    attrs: reader::Map<'a, LcStr<'a>, LcStr<'a>>,
    pair: reader::Tuple<(LcStr<'a>, reader::Nullable<'a, reader::U64<'a>>)>,
}

#[test]
fn composite_writers_accept_custom_element_writers() {
    let mut custom = BlockWriter::<CompositeHashedLcRowWriter>::new();
    let mut default = BlockWriter::<CompositeDefaultLcRowWriter>::new();
    for (tags, ids, attrs, pair) in [
        (
            &["b", "a", "b"][..],
            &[1_u128 << 96, 7, 1_u128 << 96][..],
            &[("k", "v"), ("k", "v2")][..],
            ("x", Some(9_u64)),
        ),
        (&[], &[], &[], ("", None)),
    ] {
        custom
            .write(CompositeHashedLcRowRow {
                tags,
                ids,
                attrs,
                pair,
            })
            .unwrap();
        default
            .write(CompositeDefaultLcRowRow {
                tags,
                ids,
                attrs,
                pair,
            })
            .unwrap();
    }
    let expected = encode(default).unwrap();
    assert_eq!(encode(custom).unwrap(), expected);

    let block = parse(&expected);
    let reader = CompositeHashedLcRow::from_block(&block).unwrap();
    let mut copied = BlockWriter::<CompositeHashedLcRowWriter>::from_reader(&reader);
    for row in CompositeHashedLcRow::rows(&block).unwrap() {
        copied.write(row.unwrap()).unwrap();
    }
    assert_eq!(encode(copied).unwrap(), expected);
}

#[derive(FromBlock, WriteBlock, Copy, Clone)]
struct MapRow<'a> {
    #[col(name = "m")]
    map: reader::Map<'a, LcStr<'a>, LcStr<'a>>,
}

#[test]
fn empty_block_has_types_only_and_empty_maps_keep_prefixes() {
    let empty = encode(BlockWriter::<<MapRowItem<'_> as Row>::Writer>::new()).unwrap();
    assert_eq!(parse(&empty).num_rows, 0);
    assert_eq!(
        empty,
        single_column_block("m", &mut <MapRowItem<'_> as Row>::Writer::default().map, 0)
    );

    let mut columns = <MapRowItem<'_> as Row>::Writer::default();
    columns.map.push_default();
    columns.map.push_default();
    let bytes = single_column_block("m", &mut columns.map, 2);
    let block = parse(&bytes);
    let mut writer = BlockWriter::<<MapRowItem<'_> as Row>::Writer>::new();
    for row in MapRow::rows(&block).unwrap() {
        let row = row.unwrap();
        assert_eq!(row.map.len(), 0);
        writer.write(row).unwrap();
    }
    let encoded = encode(writer).unwrap();
    assert_eq!(encoded, bytes);
    // Two offsets plus the two LowCardinality prefixes, nothing else.
    assert_eq!(encoded.len() - empty.len(), 2 * 8 + 2 * 8);
}

#[test]
fn row_error_invalidates_the_block() {
    let source = parse(include_bytes!("../../testdata/writer_sample.native"));
    let good = round_trip::<MapRow<'_>>(&source);
    let mut bad = good.clone();
    // Corrupt the last value index so the map write fails after appending its key.
    *bad.last_mut().unwrap() = 200;
    let good = parse(&good);
    let bad = parse(&bad);
    let last = source.num_rows - 1;
    let bad_row = MapRow::from_block(&bad).unwrap().try_read(last).unwrap();
    assert_eq!(bad_row.map.len(), 1);

    let mut writer = BlockWriter::<<MapRowItem<'_> as Row>::Writer>::new();
    for row in MapRow::rows(&good).unwrap().take(last) {
        writer.write(row.unwrap()).unwrap();
    }
    assert!(matches!(
        writer.write(bad_row),
        Err(Error::IndexOutOfBounds(..))
    ));
    let good_row = MapRow::from_block(&good).unwrap().try_read(last).unwrap();
    assert!(matches!(writer.write(good_row), Err(Error::WriteFailed)));
    assert!(matches!(
        writer.encode(&mut Vec::new()),
        Err(Error::WriteFailed)
    ));

    assert_eq!(writer.rows(), 0);
    for row in MapRow::rows(&good).unwrap() {
        writer.write(row.unwrap()).unwrap();
    }
    let mut out = Vec::new();
    writer.encode(&mut out).unwrap();
    assert_same_values(&good, &parse(&out));
}

#[test]
fn writer_is_reusable_after_encode() {
    let source = parse(include_bytes!("../../testdata/writer_sample.native"));
    let reader = Sample::from_block(&source).unwrap();
    let mut writer = BlockWriter::<<SampleItem<'_> as Row>::Writer>::from_reader(&reader);
    let mut blocks = Vec::new();
    for _ in 0..2 {
        for row in Sample::rows(&source).unwrap() {
            writer.write(row.unwrap()).unwrap();
        }
        let mut out = Vec::new();
        writer.encode(&mut out).unwrap();
        blocks.push(out);
    }
    assert_eq!(blocks[0], blocks[1]);
    assert_same_values(&source, &parse(&blocks[1]));
}

#[test]
fn encode_into_writes_the_same_block_as_encode() {
    let source = parse(include_bytes!("../../testdata/writer_sample.native"));
    let reader = Sample::from_block(&source).unwrap();
    let filled_writer = || {
        let mut writer = BlockWriter::<<SampleItem<'_> as Row>::Writer>::from_reader(&reader);
        for row in Sample::rows(&source).unwrap() {
            writer.write(row.unwrap()).unwrap();
        }
        writer
    };

    let mut expected = Vec::new();
    filled_writer().encode(&mut expected).unwrap();
    let mut actual = Vec::new();
    filled_writer().encode_into(&mut actual).unwrap();

    assert_eq!(expected, actual);
}

#[test]
fn encode_into_rejects_a_failed_block() {
    let mut writer = BlockWriter::<<OwnedLcRowItem<'_> as Row>::Writer>::new();
    let out_of_range = chrono::NaiveDate::from_ymd_opt(1900, 1, 1).unwrap();
    let row = OwnedLcRowItem {
        s: "a",
        n: None,
        d: out_of_range,
    };
    assert!(matches!(
        writer.write(row),
        Err(Error::ValueOutOfRange("NaiveDate", "Date", _))
    ));

    let mut out = Vec::new();
    assert!(matches!(
        writer.encode_into(&mut out),
        Err(Error::WriteFailed)
    ));
    assert!(out.is_empty(), "a failed block must not write to `out`");
}

#[derive(FromBlock, WriteBlock, Copy, Clone)]
struct OwnedLcRow<'a> {
    s: LcStr<'a>,
    n: reader::LcNullable<'a, reader::Str<'a>>,
    d: reader::Lc<'a, reader::Date<'a>>,
}

#[test]
fn low_cardinality_owns_short_lived_values_and_reuses_dictionaries() {
    let rows = 907;
    let date = |i: usize| {
        chrono::NaiveDate::from_ymd_opt(2000, 1, 1).unwrap() + chrono::Days::new((i % 50) as u64)
    };
    let mut writer = BlockWriter::<<OwnedLcRowItem<'_> as Row>::Writer>::new();
    for pass in 0..2 {
        for i in 0..rows {
            // Repeat keys after crossing the UInt8 index limit; use fresh keys in the next block.
            let value = format!("v{pass}-{}", i % 300);
            let nullable = format!("n{pass}-{}", i % 300);
            writer
                .write(OwnedLcRowItem {
                    s: if i % 97 == 0 { "" } else { &value },
                    n: match i % 13 {
                        0 => None,
                        1 => Some(""),
                        _ => Some(&nullable),
                    },
                    d: date(i),
                })
                .unwrap();
        }
        let mut encoded = Vec::new();
        writer.encode(&mut encoded).unwrap();
        let block = parse(&encoded);
        assert_eq!(block.num_rows, rows);
        for (i, row) in OwnedLcRow::rows(&block).unwrap().enumerate() {
            let row = row.unwrap();
            let value = format!("v{pass}-{}", i % 300);
            let nullable = format!("n{pass}-{}", i % 300);
            assert_eq!(row.s, if i % 97 == 0 { "" } else { &value }, "row {i}");
            assert_eq!(
                row.n,
                match i % 13 {
                    0 => None,
                    1 => Some(""),
                    _ => Some(nullable.as_str()),
                },
                "row {i}"
            );
            assert_eq!(row.d, date(i), "row {i}");
        }
        for (name, keys) in [("s", 301), ("n", 302)] {
            let Mark::LowCardinality(lc) = block.mark(name).unwrap() else {
                panic!("not LowCardinality");
            };
            assert_eq!(lc.keys().unwrap().len(), keys);
            assert!(matches!(lc.indices, Indices::U16(_)));
        }
    }
}

#[test]
fn low_cardinality_value_error_fails_the_block_at_write() {
    let mut writer = BlockWriter::<<OwnedLcRowItem<'_> as Row>::Writer>::new();
    let row = |d| OwnedLcRowItem { s: "a", n: None, d };
    let ok = chrono::NaiveDate::from_ymd_opt(2000, 1, 1).unwrap();
    writer.write(row(ok)).unwrap();
    assert!(matches!(
        writer.write(row(chrono::NaiveDate::from_ymd_opt(1900, 1, 1).unwrap())),
        Err(Error::ValueOutOfRange("NaiveDate", "Date", _))
    ));
    assert!(matches!(writer.write(row(ok)), Err(Error::WriteFailed)));
    assert!(matches!(
        writer.encode(&mut Vec::new()),
        Err(Error::WriteFailed)
    ));

    assert_eq!(writer.rows(), 0);
    writer.write(row(ok)).unwrap();
    let encoded = encode(writer).unwrap();
    let block = parse(&encoded);
    assert_eq!(block.num_rows, 1);
    assert_eq!(
        OwnedLcRow::rows(&block).unwrap().next().unwrap().unwrap().d,
        ok
    );
}

#[test]
fn low_cardinality_owns_non_utf8_bytes_and_clears() {
    type Bytes<'a> = reader::Lc<'a, reader::Bytes<'a>>;
    type NullableBytes<'a> = reader::LcNullable<'a, reader::Bytes<'a>>;
    let mut writer = Lc::<super::Bytes>::default();
    let mut nullable = LcNullable::<super::Bytes>::default();
    for pass in 0..2 {
        for i in 0..907 {
            let [lo, hi] = u16::try_from(i % 300).unwrap().to_le_bytes();
            let value = vec![0xff, pass, lo, hi];
            let value = bstr::BStr::new(&value);
            FromReader::<Bytes<'_>>::write_item(&mut writer, value).unwrap();
            FromReader::<NullableBytes<'_>>::write_item(
                &mut nullable,
                match i % 13 {
                    0 => None,
                    1 => Some(bstr::BStr::new(b"")),
                    _ => Some(value),
                },
            )
            .unwrap();
        }
        let bytes = single_column_block("bytes", &mut writer, 907);
        let nullable_bytes = single_column_block("nullable", &mut nullable, 907);
        let block = parse(&bytes);
        let nullable_block = parse(&nullable_bytes);
        let reader = Bytes::try_from(&block.markers[0]).unwrap();
        let nullable_reader = NullableBytes::try_from(&nullable_block.markers[0]).unwrap();
        for i in 0..907 {
            let [lo, hi] = u16::try_from(i % 300).unwrap().to_le_bytes();
            let expected = [0xff, pass, lo, hi];
            let expected = bstr::BStr::new(&expected);
            assert_eq!(reader.try_read(i).unwrap(), expected);
            assert_eq!(
                nullable_reader.try_read(i).unwrap(),
                match i % 13 {
                    0 => None,
                    1 => Some(bstr::BStr::new(b"")),
                    _ => Some(expected),
                }
            );
        }
        for (block, keys) in [(&block, 301), (&nullable_block, 302)] {
            let Mark::LowCardinality(lc) = &block.markers[0] else {
                panic!("not LowCardinality");
            };
            assert_eq!(lc.keys().unwrap().len(), keys);
            assert!(matches!(lc.indices, Indices::U16(_)));
        }
        writer.clear();
        nullable.clear();
    }
}

#[test]
fn low_cardinality_preserves_float_bits() {
    type Floats<'a> = reader::Lc<'a, reader::F64<'a>>;
    let mut writer = Lc::<FixedWidthColumn<F64>>::default();
    let bits = [
        0,
        (-0.0_f64).to_bits(),
        0x7ff8_0000_0000_0001,
        0x7ff8_0000_0000_0002,
        0x7ff8_0000_0000_0001,
    ];
    for bits in bits {
        FromReader::<Floats<'_>>::write_item(&mut writer, f64::from_bits(bits)).unwrap();
    }
    let bytes = single_column_block("floats", &mut writer, bits.len());
    let block = parse(&bytes);
    let reader = Floats::try_from(&block.markers[0]).unwrap();
    for (i, bits) in bits.into_iter().enumerate() {
        assert_eq!(reader.try_read(i).unwrap().to_bits(), bits);
    }
    let Mark::LowCardinality(lc) = &block.markers[0] else {
        panic!("not LowCardinality");
    };
    assert_eq!(lc.keys().unwrap().len(), 4);
}

#[test]
fn fixed_string_rejects_long_values() {
    let mut writer = FixedWidthColumn::with_capacity(FixedStr { size: 2 }, 1);
    assert!(matches!(
        FromReader::<reader::FixedStr<'_>>::write_item(&mut writer, "abc"),
        Err(Error::FixedStringOverflow(3, 2))
    ));
    FromReader::<reader::FixedStr<'_>>::write_item(&mut writer, "a").unwrap();
    let mut data = Vec::new();
    writer.write_data(&mut data).unwrap();
    assert_eq!(data, b"a\0");
}

#[test]
fn parameterized_type_names_match_clickhouse_spelling() {
    assert_eq!(
        type_name(&FixedWidthColumn::new(Enum8::new(&[
            ("it's", 1),
            ("b\\c", -2)
        ]))),
        r"Enum8('it\'s' = 1, 'b\\c' = -2)"
    );
    assert_eq!(
        type_name(&FixedWidthColumn::new(DateTime64 {
            precision: 6,
            tz: Some(Tz::Europe__Berlin),
        })),
        "DateTime64(6, 'Europe/Berlin')"
    );
    assert_eq!(
        type_name(&FixedWidthColumn::<DateTime>::default()),
        "DateTime"
    );
    assert_eq!(
        type_name(&FixedWidthColumn::new(Decimal64 { scale: 4 })),
        "Decimal(18, 4)"
    );
    assert_eq!(
        type_name(&FixedWidthColumn::new(Interval {
            kind: interval::Kind::Week,
        })),
        "IntervalWeek"
    );
}

#[test]
fn values_that_do_not_fit_the_column_are_rejected() {
    let mut writer = FixedWidthColumn::new(Enum8::new(&[("a", 1)]));
    assert!(FromReader::<reader::Enum8<'_>>::write_item(&mut writer, "b").is_err());

    let mut writer = FixedWidthColumn::new(Decimal32 { scale: 2 });
    FromReader::<reader::Decimal32<'_>>::write_item(&mut writer, Decimal::new(12_345, 3)).unwrap();
    assert!(
        FromReader::<reader::Decimal32<'_>>::write_item(
            &mut writer,
            Decimal::new(i64::from(i32::MAX), 0)
        )
        .is_err()
    );
    let mut data = Vec::new();
    writer.write_data(&mut data).unwrap();
    // 12.345 rounds to 12.35 at scale 2.
    assert_eq!(data, 1235i32.to_le_bytes());

    let mut writer = FixedWidthColumn::new(Interval {
        kind: interval::Kind::Day,
    });
    assert!(
        FromReader::<reader::Interval<'_>>::write_item(&mut writer, TimeDelta::hours(36)).is_err()
    );
    FromReader::<reader::Interval<'_>>::write_item(&mut writer, TimeDelta::days(-2)).unwrap();
    let mut data = Vec::new();
    writer.write_data(&mut data).unwrap();
    assert_eq!(data, (-2i64).to_le_bytes());

    let before_epoch = chrono::DateTime::from_timestamp(-1, 0)
        .unwrap()
        .with_timezone(&Tz::UTC);
    let mut writer = FixedWidthColumn::<DateTime>::default();
    assert!(FromReader::<reader::DateTime<'_>>::write_item(&mut writer, before_epoch).is_err());

    let mut writer = FixedWidthColumn::new(DateTime64 {
        precision: 10,
        tz: None,
    });
    assert!(matches!(
        FromReader::<reader::DateTime64<'_>>::write_item(&mut writer, before_epoch),
        Err(Error::ValueOutOfRange(_, "precision (0..=9)", _))
    ));
}

#[derive(FromBlock, WriteBlock, Copy, Clone)]
struct LcFixedRow<'a> {
    id: reader::Lc<'a, reader::Uuid<'a>>,
    t: reader::Lc<'a, reader::DateTime<'a>>,
    x: reader::Lc<'a, reader::F64<'a>>,
    n: reader::Lc<'a, reader::U32<'a>>,
    ip: reader::LcNullable<'a, reader::Ipv6<'a>>,
    ids: reader::Array<'a, reader::Lc<'a, reader::U128<'a>>>,
    addrs: reader::Array<'a, reader::Lc<'a, reader::U64<'a>>>,
}

#[test]
fn low_cardinality_of_fixed_size_types_round_trips() {
    // ClickHouse needs allow_suspicious_low_cardinality_types to produce this fixture.
    let source = parse(include_bytes!("../../testdata/lc_fixed_types.native"));
    let encoded = round_trip::<LcFixedRow<'_>>(&source);
    let output = parse(&encoded);
    assert_same_values(&source, &output);
    assert_eq!(round_trip::<LcFixedRow<'_>>(&output), encoded);
}

#[test]
fn low_cardinality_byte_keys_handle_all_lengths_nuls_and_collisions() {
    #[derive(Default)]
    struct CollidingHasher;
    impl std::hash::Hasher for CollidingHasher {
        fn finish(&self) -> u64 {
            0
        }
        fn write(&mut self, _: &[u8]) {}
    }
    type Hasher = std::hash::BuildHasherDefault<CollidingHasher>;

    let mut values: Vec<Vec<u8>> = vec![
        vec![],
        vec![0],
        vec![0, 0],
        vec![0, 0, 0],
        vec![0, 0, 0, 0],
        vec![b'a', 0],
        vec![b'a', b'a'],
        vec![b'a', b'b', 0],
        vec![b'a', 0, b'b'],
    ];
    for len in 1..=40usize {
        let base = vec![b'x'; len];
        let mut diff_first = base.clone();
        diff_first[0] = b'y';
        let mut diff_mid = base.clone();
        diff_mid[len / 2] = b'z';
        let mut diff_last = base.clone();
        diff_last[len - 1] = b'w';
        values.extend([base, diff_first, diff_mid, diff_last]);
    }
    // We write every value twice so the test exercises both misses and hits across every length tier.
    let repeat = values.clone();
    values.extend(repeat);

    let mut writer = Lc::<Bytes, Hasher>::default();
    for round in 0..2 {
        for value in &values {
            writer.write(value.as_slice()).unwrap();
        }
        let bytes = single_column_block("values", &mut writer, values.len());
        let block = parse(&bytes);
        let reader = reader::Lc::<reader::Bytes<'_>>::try_from(&block.markers[0]).unwrap();
        for (i, expected) in values.iter().enumerate() {
            assert_eq!(
                <&[u8]>::from(reader.try_read(i).unwrap()),
                expected.as_slice(),
                "round {round} row {i}"
            );
        }
        writer.clear();
    }

    // We write both None and Some("") so the test confirms an empty string gets its own slot while slot zero stays NULL.
    let mut nullable = LcNullable::<Str, Hasher>::default();
    let nullable_rows = [
        None,
        Some(""),
        Some("a"),
        Some(""),
        None,
        Some("1234567890"),
    ];
    for &row in &nullable_rows {
        nullable.write(row).unwrap();
    }
    let bytes = single_column_block("values", &mut nullable, nullable_rows.len());
    let block = parse(&bytes);
    let reader = reader::LcNullable::<reader::Str<'_>>::try_from(&block.markers[0]).unwrap();
    for (i, expected) in nullable_rows.iter().enumerate() {
        assert_eq!(reader.try_read(i).unwrap(), *expected);
    }
}
