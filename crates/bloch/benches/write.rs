use std::{fs, hint::black_box, time::Duration};

#[cfg(feature = "mimalloc")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[path = "common/sample.rs"]
mod sample;

use bloch::writer::{self, Row, ValueWriter as _};
use bloch::{BlockWriter, parse::block::parse_many};
use clickhouse::rowbinary::{de::deserialize_row_without_validation, ser::serialize_row_binary};
use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use testresult::TestResult;

include!("common/write_sample.rs");

const ROWS: usize = 1_000_000;
const BATCH_ROWS: usize = 300_000;

fn rowbinary_rows(mut input: &[u8]) -> TestResult<Vec<BenchmarkSample<'_>>> {
    let mut rows = Vec::new();
    while !input.is_empty() {
        rows.push(deserialize_row_without_validation(&mut input)?);
    }
    Ok(rows)
}

fn write_rowbinary(rows: &[BenchmarkSample<'_>]) -> TestResult<usize> {
    let mut input = rows.iter().cycle().take(ROWS);
    let mut bytes = 0;
    for _ in 0..ROWS.div_ceil(BATCH_ROWS) {
        let mut out = Vec::new();
        for row in input.by_ref().take(BATCH_ROWS) {
            serialize_row_binary(&mut out, row)?;
        }
        bytes += black_box(&out).len();
    }
    Ok(bytes)
}

fn write_native<R>(rows: &[R], mut observe: impl FnMut(&[u8])) -> TestResult<usize>
where
    R: Row + Copy,
    R::Writer: Default,
{
    let mut input = rows.iter().copied().cycle().take(ROWS);
    let mut bytes = 0;
    // The ingest cache drops each writer after encoding a batch. We start fresh
    // here so the benchmark includes the allocations the cache pays for.
    for _ in 0..ROWS.div_ceil(BATCH_ROWS) {
        let mut writer = BlockWriter::<R::Writer>::new();
        for row in input.by_ref().take(BATCH_ROWS) {
            writer.write(row)?;
        }
        let mut out = Vec::new();
        writer.encode(&mut out)?;
        bytes += out.len();
        observe(&out);
    }
    Ok(bytes)
}

fn bench_kind_slots(c: &mut Criterion) {
    let testdata = concat!(env!("CARGO_MANIFEST_DIR"), "/benches/testdata/");
    let rb_data = fs::read(format!("{testdata}benchmark_sample.rb")).expect("RowBinary fixture");
    let rows = rowbinary_rows(&rb_data).expect("RowBinary fixture decodes");

    let mut kinds = Vec::new();
    let mut kind_id = |kind| {
        kinds
            .iter()
            .position(|&known| known == kind)
            .unwrap_or_else(|| {
                kinds.push(kind);
                kinds.len() - 1
            })
    };
    let event_kinds: Vec<_> = rows.iter().map(|row| row.kind).collect();
    let event_kind_ids: Vec<_> = event_kinds.iter().map(|&kind| kind_id(kind)).collect();
    let frame_kinds: Vec<_> = rows.iter().map(|row| row.frame_kinds.as_slice()).collect();
    let frame_kind_ids: Vec<Vec<_>> = frame_kinds
        .iter()
        .map(|row| row.iter().map(|&kind| kind_id(kind)).collect())
        .collect();
    let slot =
        |col: &mut writer::Lc<writer::Str>, slots: &mut [Option<writer::LcSlot>], id: usize| {
            let slot = match slots[id] {
                Some(slot) => slot,
                None => *slots[id].insert(col.slot(kinds[id])?),
            };
            col.push_slot(slot);
            bloch::Result::Ok(())
        };

    let mut group = c.benchmark_group("write_kind_slots");
    group.throughput(Throughput::Elements(event_kinds.len() as u64));
    group.bench_function("event_kind/names", |b| {
        b.iter(|| {
            let mut col = writer::Lc::<writer::Str>::default();
            for &kind in black_box(&event_kinds) {
                col.write(kind).unwrap();
            }
            black_box(&col);
        })
    });
    group.bench_function("event_kind/slots", |b| {
        b.iter(|| {
            let mut col = writer::Lc::<writer::Str>::default();
            let mut slots = vec![None; kinds.len()];
            for &id in black_box(&event_kind_ids) {
                slot(&mut col, &mut slots, id).unwrap();
            }
            black_box(&col);
        })
    });
    group.throughput(Throughput::Elements(
        frame_kinds.iter().map(|row| row.len() as u64).sum(),
    ));
    group.bench_function("frame_kind/names", |b| {
        b.iter(|| {
            let mut col = writer::Array::<writer::Lc<writer::Str>>::default();
            for &row in black_box(&frame_kinds) {
                col.write(row).unwrap();
            }
            black_box(&col);
        })
    });
    group.bench_function("frame_kind/slots", |b| {
        b.iter(|| {
            let mut col = writer::Array::<writer::Lc<writer::Str>>::default();
            let mut slots = vec![None; kinds.len()];
            for row in black_box(&frame_kind_ids) {
                col.write_with(row, |col, &id| slot(col, &mut slots, id))
                    .unwrap();
            }
            black_box(&col);
        })
    });
    group.finish();
}

fn make_lc_strings(distinct: usize, min_len: usize, max_len: usize, rows: usize) -> Vec<String> {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789-_./:";
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15 ^ (distinct as u64) ^ ((max_len as u64) << 32);
    let mut next_below = |bound: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        usize::try_from(state % (bound as u64)).expect("remainder fits in usize")
    };
    let span = max_len - min_len + 1;
    let dict: Vec<String> = (0..distinct)
        .map(|i| {
            let len = min_len + next_below(span);
            let mut s = String::with_capacity(len);
            let suffix_len = min_len.min(3);
            for _ in 0..len - suffix_len {
                let idx = next_below(ALPHABET.len());
                s.push(ALPHABET[idx] as char);
            }
            let mut n = i;
            for _ in 0..suffix_len {
                s.push(ALPHABET[n % ALPHABET.len()] as char);
                n /= ALPHABET.len();
            }
            s
        })
        .collect();
    (0..rows)
        .map(|_| {
            // Skewed selection: 80% of rows hit the top 20% of dictionary values,
            // matching typical LowCardinality distributions.
            let hot = (distinct / 5).max(1);
            let idx = if next_below(10) < 8 {
                next_below(hot)
            } else {
                next_below(distinct)
            };
            dict[idx].clone()
        })
        .collect()
}

fn bench_lc_strings(c: &mut Criterion) {
    const STRING_ROWS: usize = 100_000;
    let cases = [
        ("le8_8d", make_lc_strings(8, 3, 8, STRING_ROWS)),
        ("9_16_1500d", make_lc_strings(1500, 9, 16, STRING_ROWS)),
        ("17_32_100d", make_lc_strings(100, 17, 32, STRING_ROWS)),
        ("33_64_100d", make_lc_strings(100, 35, 56, STRING_ROWS)),
        ("65_128_100d", make_lc_strings(100, 65, 118, STRING_ROWS)),
    ];
    let mixed: Vec<String> = (0..STRING_ROWS)
        .map(|i| match i % 20 {
            0..=9 => cases[0].1[i].clone(),
            10..=13 => cases[1].1[i].clone(),
            14..=16 => cases[2].1[i].clone(),
            17..=18 => cases[3].1[i].clone(),
            _ => cases[4].1[i].clone(),
        })
        .collect();

    let mut group = c.benchmark_group("write_lc_strings");
    group.throughput(Throughput::Elements(STRING_ROWS as u64));
    for (name, values) in &cases {
        let refs: Vec<&str> = values.iter().map(String::as_str).collect();
        group.bench_function(*name, |b| {
            b.iter(|| {
                let mut col = writer::Lc::<writer::Str>::default();
                for &s in black_box(&refs) {
                    col.write(s).unwrap();
                }
                black_box(&col);
            })
        });
    }
    let mixed_refs: Vec<&str> = mixed.iter().map(String::as_str).collect();
    group.bench_function("mixed", |b| {
        b.iter(|| {
            let mut col = writer::Lc::<writer::Str>::default();
            for &s in black_box(&mixed_refs) {
                col.write(s).unwrap();
            }
            black_box(&col);
        })
    });
    group.finish();
}

fn bench_writers(c: &mut Criterion) {
    let testdata = concat!(env!("CARGO_MANIFEST_DIR"), "/benches/testdata/");
    let rb_data = fs::read(format!("{testdata}benchmark_sample.rb")).expect("RowBinary fixture");
    let rows = rowbinary_rows(&rb_data).expect("RowBinary fixture decodes");
    assert!(!rows.is_empty(), "fixture must contain rows");
    let lc_rows: Vec<_> = rows.iter().map(LcColsRow::from).collect();
    let plain_rows: Vec<_> = rows.iter().map(PlainColsRow::from).collect();

    // We check the encoded blocks before timing so decoding doesn't count as write time.
    macro_rules! scalar {
        ($actual:ident, $expected:ident, $($field:ident),+ $(,)?) => {$(
            assert_eq!($actual.$field, $expected.$field, stringify!($field));
        )+};
    }
    macro_rules! array {
        ($actual:ident, $expected:ident, $($field:ident),+ $(,)?) => {$(
            assert_eq!(
                $actual.$field.try_collect_vec().unwrap(),
                $expected.$field,
                stringify!($field),
            );
        )+};
    }
    macro_rules! validate_native {
        ($reader:ident, $values:ident) => {{
            let mut expected = rows.iter().cycle();
            let mut checked = 0;
            let bytes = write_native(&$values, |out| {
                for block in parse_many(out).expect("encoded block parses") {
                    for actual in $reader::rows(&block).expect("encoded columns decode") {
                        let actual = actual.expect("encoded row decodes");
                        let expected = expected.next().unwrap();
                        scalar!(
                            actual, expected, project, kind, rate_hz, host, thread, pod, container,
                            namespace, version, kernel, host_ip, service, exe,
                        );
                        assert_eq!(actual.timestamp.to_utc(), expected.timestamp);
                        assert_eq!(actual.count.to_bits(), expected.count.to_bits());
                        array!(
                            actual,
                            expected,
                            tags,
                            frame_kinds,
                            frame_symbolized,
                            frame_file_ids,
                            frame_addrs,
                        );
                        checked += 1;
                    }
                }
            })
            .unwrap();
            assert_eq!(checked, ROWS);
            bytes
        }};
    }
    let rb_bytes = write_rowbinary(&rows).unwrap();
    let lc_bytes = validate_native!(LcCols, lc_rows);
    let plain_bytes = validate_native!(PlainCols, plain_rows);
    eprintln!(
        "{ROWS} slice-backed rows in {} fresh batches (max {BATCH_ROWS} rows): RowBinary {rb_bytes} bytes, Native LC {lc_bytes} bytes, Native plain {plain_bytes} bytes",
        ROWS.div_ceil(BATCH_ROWS),
    );

    let mut group = c.benchmark_group("write");
    group.throughput(Throughput::Elements(ROWS as u64));
    group.bench_function("rowbinary", |b| {
        b.iter(|| write_rowbinary(black_box(&rows)).unwrap())
    });
    group.bench_function("native_lc", |b| {
        b.iter(|| {
            write_native(black_box(&lc_rows), |out| {
                black_box(out);
            })
            .unwrap()
        })
    });
    group.bench_function("native_plain", |b| {
        b.iter(|| {
            write_native(black_box(&plain_rows), |out| {
                black_box(out);
            })
            .unwrap()
        })
    });
    group.finish();
}

criterion_group! {
    name = benches;
    config = Criterion::default()
        .warm_up_time(Duration::from_secs(5))
        .measurement_time(Duration::from_secs(20))
        .sample_size(20);
    targets = bench_writers, bench_kind_slots, bench_lc_strings
}
criterion_main!(benches);
