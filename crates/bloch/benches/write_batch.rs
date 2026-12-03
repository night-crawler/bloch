use std::alloc::{Allocator, Global};
use std::{fs, hint::black_box};

use bloch::BlockWriter;
use bloch::writer::Row;
use bumpalo::Bump;
use clickhouse::rowbinary::de::deserialize_row_without_validation;
use criterion::{Criterion, Throughput, criterion_group, criterion_main};

#[path = "common/arena.rs"]
mod arena;
#[path = "common/sample.rs"]
mod sample;
include!("common/write_sample.rs");

#[cfg(feature = "mimalloc")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn encode<R: Row + Copy>(
    rows: &[R],
    writer: &mut BlockWriter<R::Writer>,
    bytes: &mut impl std::io::Write,
) {
    for &row in rows {
        writer.write(row).unwrap();
    }
    writer.encode(bytes).unwrap();
}

fn fresh<R: Row + Copy, A: Allocator>(rows: &[R], alloc: A) -> Vec<u8, A>
where
    R::Writer: Default,
{
    let mut bytes = Vec::new_in(alloc);
    encode(rows, &mut BlockWriter::new(), &mut bytes);
    bytes
}

fn compare<R: Row + Copy>(c: &mut Criterion, name: &str, rows: &[R])
where
    R::Writer: Default,
{
    let mut arena = Bump::new();
    let expected = fresh(rows, Global);
    assert_eq!(expected, fresh(rows, arena::Arena(&arena)));
    arena.reset();
    let mut writer = BlockWriter::new();
    let mut bytes = Vec::new();
    for _ in 0..2 {
        bytes.clear();
        encode(rows, &mut writer, &mut bytes);
        assert_eq!(bytes, expected);
    }

    let mut group = c.benchmark_group(name);
    group.throughput(Throughput::Elements(rows.len() as u64));
    group.bench_function("global", |b| {
        b.iter(|| drop(black_box(fresh(black_box(rows), Global))));
    });
    group.bench_function("arena", |b| {
        b.iter(|| {
            drop(black_box(fresh(black_box(rows), arena::Arena(&arena))));
            arena.reset();
        });
    });
    group.bench_function("reuse_output", |b| {
        b.iter(|| {
            bytes.clear();
            encode(black_box(rows), &mut BlockWriter::new(), &mut bytes);
            black_box(bytes.as_slice());
        });
    });
    group.bench_function("reuse_writer_and_output", |b| {
        b.iter(|| {
            bytes.clear();
            encode(black_box(rows), &mut writer, &mut bytes);
            black_box(bytes.as_slice());
        });
    });
    group.finish();
}

fn write_batch(c: &mut Criterion) {
    let data = fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/benches/testdata/benchmark_sample.rb"
    ))
    .expect("RowBinary fixture");
    let mut input = data.as_slice();
    let samples: Vec<BenchmarkSample<'_>> = (0..1024)
        .map(|_| deserialize_row_without_validation(&mut input).unwrap())
        .collect();
    compare(
        c,
        "write_batch/plain",
        &samples.iter().map(PlainColsRow::from).collect::<Vec<_>>(),
    );
    compare(
        c,
        "write_batch/lc",
        &samples.iter().map(LcColsRow::from).collect::<Vec<_>>(),
    );
}

criterion_group!(benches, write_batch);
criterion_main!(benches);
