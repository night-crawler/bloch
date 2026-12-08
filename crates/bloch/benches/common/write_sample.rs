use bloch::reader::{
    Array, Bool, DateTime, F64, Ipv6, Lc, LcNullable, LcNullableTrustedStr, LcTrustedStr, Nullable,
    U32, U64, U128, Uuid,
};
use bloch::{FromBlock, WriteBlock};

use crate::sample::BenchmarkSample;

#[derive(FromBlock, WriteBlock, Copy, Clone)]
struct LcCols<'a> {
    project: Lc<'a, Uuid<'a>>,
    kind: LcTrustedStr<'a>,
    timestamp: Lc<'a, DateTime<'a>>,
    count: Lc<'a, F64<'a>>,
    rate_hz: Lc<'a, U32<'a>>,

    host: LcNullableTrustedStr<'a>,
    thread: LcNullableTrustedStr<'a>,
    pod: LcNullableTrustedStr<'a>,
    container: LcNullableTrustedStr<'a>,
    namespace: LcNullableTrustedStr<'a>,
    version: LcNullableTrustedStr<'a>,
    kernel: LcNullableTrustedStr<'a>,

    host_ip: LcNullable<'a, Ipv6<'a>>,

    service: LcNullableTrustedStr<'a>,
    tags: Array<'a, LcTrustedStr<'a>>,
    exe: LcNullableTrustedStr<'a>,

    #[col(name = "frames.kind")]
    frame_kinds: Array<'a, LcTrustedStr<'a>>,

    #[col(name = "frames.symbolized")]
    frame_symbolized: Array<'a, Bool<'a>>,

    #[col(name = "frames.file_id")]
    frame_file_ids: Array<'a, Lc<'a, U128<'a>>>,

    #[col(name = "frames.addr")]
    frame_addrs: Array<'a, Lc<'a, U64<'a>>>,
}

#[derive(FromBlock, WriteBlock, Copy, Clone)]
struct PlainCols<'a> {
    project: Uuid<'a>,
    kind: LcTrustedStr<'a>,
    timestamp: DateTime<'a>,
    count: F64<'a>,
    rate_hz: U32<'a>,

    host: LcNullableTrustedStr<'a>,
    thread: LcNullableTrustedStr<'a>,
    pod: LcNullableTrustedStr<'a>,
    container: LcNullableTrustedStr<'a>,
    namespace: LcNullableTrustedStr<'a>,
    version: LcNullableTrustedStr<'a>,
    kernel: LcNullableTrustedStr<'a>,

    host_ip: Nullable<'a, Ipv6<'a>>,

    service: LcNullableTrustedStr<'a>,
    tags: Array<'a, LcTrustedStr<'a>>,
    exe: LcNullableTrustedStr<'a>,

    #[col(name = "frames.kind")]
    frame_kinds: Array<'a, LcTrustedStr<'a>>,

    #[col(name = "frames.symbolized")]
    frame_symbolized: Array<'a, Bool<'a>>,

    #[col(name = "frames.file_id")]
    frame_file_ids: Array<'a, U128<'a>>,

    #[col(name = "frames.addr")]
    frame_addrs: Array<'a, U64<'a>>,
}

// Both layouts borrow the same arrays so their encoding times are comparable.
macro_rules! value_rows {
    ($($row:ident),+ $(,)?) => {$(
        impl<'a> From<&'a BenchmarkSample<'_>> for $row<'a> {
            fn from(value: &'a BenchmarkSample<'_>) -> Self {
                Self {
                    project: value.project,
                    kind: value.kind,
                    timestamp: value.timestamp,
                    count: value.count,
                    rate_hz: value.rate_hz,
                    host: value.host,
                    thread: value.thread,
                    pod: value.pod,
                    container: value.container,
                    namespace: value.namespace,
                    version: value.version,
                    kernel: value.kernel,
                    host_ip: value.host_ip,
                    service: value.service,
                    tags: &value.tags,
                    exe: value.exe,
                    frame_kinds: &value.frame_kinds,
                    frame_symbolized: &value.frame_symbolized,
                    frame_file_ids: &value.frame_file_ids,
                    frame_addrs: &value.frame_addrs,
                }
            }
        }
    )+};
}
value_rows!(LcColsRow, PlainColsRow);
