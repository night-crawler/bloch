use std::hint::black_box;

use bloch::reader::{Array, LcTrustedStr, TryRead as _};
use criterion::{Criterion, Throughput};

type FrameKinds<'a> = Array<'a, LcTrustedStr<'a>>;
const ROWS: usize = 256;

fn collect_batch(kinds: FrameKinds<'_>) -> bloch::Result<()> {
    let mut batch = Vec::with_capacity(ROWS);
    for i in 0..ROWS {
        batch.push(kinds.try_read(i)?.try_collect_vec()?);
    }
    black_box(batch);
    Ok(())
}

pub fn bench_frame_kinds(c: &mut Criterion, kinds: FrameKinds<'_>) {
    let mut group = c.benchmark_group("collect_frame_kinds");
    group.throughput(Throughput::Elements(ROWS as u64));
    group.bench_function("try_collect_vec", |b| {
        b.iter(|| collect_batch(black_box(kinds)).unwrap());
    });
    group.finish();
}
