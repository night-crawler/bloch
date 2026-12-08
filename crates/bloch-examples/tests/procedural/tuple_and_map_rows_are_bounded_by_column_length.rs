use bloch::parse::block::parse_single;
use bloch::value::MapIterator;
use testresult::TestResult;

const _SQL: &str = r#"
-- Two rows but no array elements or map entries: element counts cannot give the row count.
select
    ([]::Array(UInt8), toUInt8(number))             as t,
    map()::Map(String, UInt8)                       as m,
    (toUInt8(number), '')::Tuple(a UInt8, b String) as nt
from numbers(2) format Native;
"#;

#[test]
fn tuple_and_map_rows_are_bounded_by_column_length() -> TestResult {
    let data = std::fs::read(crate::common::fixture(
        "tuple_of_empty_array_and_empty_map.native",
    ))?;
    let (_, block) = parse_single(&data)?;

    assert_eq!(block.num_rows, 2);

    for name in ["t", "m", "nt"] {
        let mark = block.mark(name)?;
        assert_eq!(mark.len(), block.num_rows, "{name}");
        assert!(mark.get(block.num_rows - 1)?.is_some(), "{name}");
        assert!(mark.get(block.num_rows)?.is_none(), "{name}");
    }

    let t: (&[u8], u8) = block.mark("t")?.get(1)?.unwrap().try_into()?;
    assert_eq!(t, (&[][..], 1));
    let m: MapIterator<&str, u8> = block.mark("m")?.get(1)?.unwrap().try_into()?;
    assert_eq!(m.collect::<Result<Vec<_>, _>>()?, []);
    let nt: (u8, &str) = block.mark("nt")?.get(1)?.unwrap().try_into()?;
    assert_eq!(nt, (1, ""));
    Ok(())
}
