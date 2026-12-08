pub const NEED_GLOBAL_DICTIONARY_BIT: u64 = 1u64 << 8;
pub const HAS_ADDITIONAL_KEYS_BIT: u64 = 1u64 << 9;
pub const NEED_UPDATE_DICTIONARY_BIT: u64 = 1u64 << 10;

pub const TUINT8: u64 = 0;
pub const TUINT16: u64 = 1;
pub const TUINT32: u64 = 2;
pub const TUINT64: u64 = 3;

pub const LOW_CARDINALITY_VERSION: u64 = 1;

/// Maximum column count the Native block parser accepts (`DEFAULT_NATIVE_BINARY_MAX_NUM_COLUMNS`).
pub const MAX_NUM_COLUMNS: usize = 1_000_000;

/// Maximum row count the Native block parser accepts (`DEFAULT_NATIVE_BINARY_MAX_NUM_ROWS`).
pub const MAX_NUM_ROWS: usize = 1_000_000_000_000;

/// Maximum number of types a `Dynamic` column can store outside its shared variant.
pub const MAX_DYNAMIC_TYPES: usize = 254;

/// Dynamic prefix version that includes `max_dynamic_types` before the type count.
pub const DYNAMIC_SERIALIZATION_V1: u64 = 1;
/// Dynamic prefix version that omits `max_dynamic_types`.
pub const DYNAMIC_SERIALIZATION_V2: u64 = 2;

/// JSON prefix version that includes `max_dynamic_paths` before the path count.
pub const JSON_SERIALIZATION_V1: u64 = 0;
/// JSON prefix version that omits `max_dynamic_paths`.
pub const JSON_SERIALIZATION_V2: u64 = 2;
