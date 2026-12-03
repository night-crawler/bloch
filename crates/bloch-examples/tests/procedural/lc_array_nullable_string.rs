use bloch::BStr;
use bloch::error::Error;
use bloch::parse::block::parse_single;
use bloch::value::LowCardinalitySliceIterator;
use pretty_assertions::assert_eq;
use testresult::TestResult;

const _SQL: &str = r#"
drop table if exists array_lc_nullable_string;

create table array_lc_nullable_string
(
    id  Int64,
    arr Array(LowCardinality(Nullable(String)))
) engine = MergeTree order by tuple();

insert into array_lc_nullable_string (id, arr) values
    (0, ['apple', 'banana', null]),
    (1, [null, 'date', 'elderberry']),
    (2, ['fig', null, 'honeydew']),
    (3, [null]),
    (4, []),
    (5, ['lemon', null, 'mango']);

select * from array_lc_nullable_string order by id format Native;
"#;

#[test]
fn lc_array_nullable_string() -> TestResult {
    let buf = std::fs::read(crate::common::fixture("array_lc_nullable_string.native"))?;
    let (_, block) = parse_single(&buf)?;

    let expected_arrays = [
        vec![Some("apple"), Some("banana"), None],
        vec![None, Some("date"), Some("elderberry")],
        vec![Some("fig"), None, Some("honeydew")],
        vec![None],
        vec![],
        vec![Some("lemon"), None, Some("mango")],
    ];

    let strings_marker = &block.markers[1];
    for (i, expected) in expected_arrays.iter().enumerate() {
        let it: LowCardinalitySliceIterator = strings_marker.get(i)?.unwrap().try_into()?;
        let mut actual = vec![];
        for value in it {
            let value: Option<&str> = value?.try_into()?;
            actual.push(value);
        }
        assert_eq!(actual, *expected, "Mismatch at index {i}");

        let actual = strings_marker
            .get_array_lc_opt_strs(i)?
            .unwrap()
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(
            actual,
            expected
                .iter()
                .map(|s| s.map(BStr::new))
                .collect::<Vec<_>>(),
            "Mismatch at index {i} (get_array_lc_opt_strs)"
        );
    }
    assert!(matches!(
        strings_marker.get_array_lc_strs(0),
        Err(Error::MismatchedType(
            "LowCardinality(Nullable)",
            "LowCardinality"
        ))
    ));

    Ok(())
}
