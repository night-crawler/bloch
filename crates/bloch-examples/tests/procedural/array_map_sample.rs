use std::collections::HashMap;

use bloch::parse::block::parse_single;
use bloch::value::MapSliceIterator;
use pretty_assertions::assert_eq;
use testresult::TestResult;

const _SQL: &str = r#"
drop table if exists array_map_sample;

create table array_map_sample
(
    id      Int64,
    arr_map Array(Map(String, String))
) engine = MergeTree order by tuple();

insert into array_map_sample (id, arr_map) values
    (0, [mapFromArrays(['a', 'b'], ['apple', 'banana']), mapFromArrays(['c'], ['cherry'])]),
    (1, [mapFromArrays(['d'], ['date']), mapFromArrays(['e', 'f'], ['elderberry', 'fig'])]),
    (2, [mapFromArrays(['g', 'h'], ['grape', 'honeydew'])]),
    (3, [mapFromArrays(['i'], ['kiwi'])]),
    (4, []),
    (5, [mapFromArrays(['j', 'k'], ['lemon', 'mango'])]);

select * from array_map_sample order by id format Native;
"#;

#[test]
fn array_map_sample() -> TestResult {
    let buf = std::fs::read(crate::common::fixture("array_map_sample.native"))?;
    let (_, block) = parse_single(&buf)?;

    let expected = [
        vec![
            HashMap::from([("a", "apple"), ("b", "banana")]),
            HashMap::from([("c", "cherry")]),
        ],
        vec![
            HashMap::from([("d", "date")]),
            HashMap::from([("e", "elderberry"), ("f", "fig")]),
        ],
        vec![HashMap::from([("g", "grape"), ("h", "honeydew")])],
        vec![HashMap::from([("i", "kiwi")])],
        vec![],
        vec![HashMap::from([("j", "lemon"), ("k", "mango")])],
    ];

    let map_marker = &block.markers[1];
    for (i, expected) in expected.iter().enumerate() {
        let map_slice_iterator: MapSliceIterator<&str, &str> =
            map_marker.get(i)?.unwrap().try_into()?;
        let mut actual = vec![];

        for map in map_slice_iterator.flatten() {
            let map = map.flatten().collect::<HashMap<&str, &str>>();
            actual.push(map);
        }
        assert_eq!(actual, *expected, "Mismatch at index {i}");
    }

    Ok(())
}
