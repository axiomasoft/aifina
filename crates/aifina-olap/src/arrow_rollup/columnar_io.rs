use super::*;

/// Validates that an Arrow `Schema` contains zero `Float16`, `Float32`, or `Float64` columns.
pub fn validate_schema_no_floats(schema: &Schema) -> Result<(), OlapError> {
    for field in schema.fields() {
        reject_float_datatype(field.name(), field.data_type())?;
    }
    Ok(())
}

fn reject_float_datatype(field_name: &str, dt: &DataType) -> Result<(), OlapError> {
    match dt {
        DataType::Float16 | DataType::Float32 | DataType::Float64 => {
            Err(OlapError::FloatColumnForbidden(format!(
                "column '{field_name}' uses forbidden floating-point type {dt:?}; use Int64 or Decimal128(38, 2)"
            )))
        }
        DataType::List(inner) | DataType::LargeList(inner) | DataType::FixedSizeList(inner, _) => {
            reject_float_datatype(field_name, inner.data_type())
        }
        DataType::Struct(children) => {
            for child in children {
                reject_float_datatype(child.name(), child.data_type())?;
            }
            Ok(())
        }
        DataType::Map(inner, _) => reject_float_datatype(field_name, inner.data_type()),
        _ => Ok(()),
    }
}

/// Default ceiling on rows decoded from one Arrow IPC or Parquet input.
pub const MAX_INPUT_ROWS: u64 = 50_000_000;
/// Default ceiling on the in-memory size of all decoded batches of one input (`2 GiB`).
pub const MAX_INPUT_DECODED_BYTES: usize = 2 * 1024 * 1024 * 1024;

/// Row and decoded-size ceilings for one input. A small file can inflate enormously (ZSTD, run
/// length or dictionary encoding), so the limits apply to what is decoded, not to the file size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputLimits {
    /// Maximum total rows.
    pub max_rows: u64,
    /// Maximum total decoded Arrow memory in bytes.
    pub max_decoded_bytes: usize,
}

impl InputLimits {
    /// The limits used by the plain `read_*` functions.
    pub const DEFAULT: Self = Self {
        max_rows: MAX_INPUT_ROWS,
        max_decoded_bytes: MAX_INPUT_DECODED_BYTES,
    };
}

/// Running total checked against [`InputLimits`] while batches are decoded.
struct BatchBudget {
    limits: InputLimits,
    rows: u64,
    bytes: usize,
}

impl BatchBudget {
    fn new(limits: InputLimits) -> Self {
        Self {
            limits,
            rows: 0,
            bytes: 0,
        }
    }

    fn admit(&mut self, batch: &RecordBatch) -> Result<(), OlapError> {
        self.rows = self
            .rows
            .saturating_add(u64::try_from(batch.num_rows()).unwrap_or(u64::MAX));
        self.bytes = self.bytes.saturating_add(batch.get_array_memory_size());
        if self.rows > self.limits.max_rows {
            return Err(OlapError::InputTooLarge(format!(
                "more than {} rows",
                self.limits.max_rows
            )));
        }
        if self.bytes > self.limits.max_decoded_bytes {
            return Err(OlapError::InputTooLarge(format!(
                "decoded size exceeds {} bytes",
                self.limits.max_decoded_bytes
            )));
        }
        Ok(())
    }
}

/// Rejects a Parquet file whose footer already declares more rows than allowed, before any decode.
fn check_declared_rows(declared: i64, limits: InputLimits) -> Result<(), OlapError> {
    let declared = u64::try_from(declared).unwrap_or(u64::MAX);
    if declared > limits.max_rows {
        return Err(OlapError::InputTooLarge(format!(
            "Parquet footer declares {declared} rows, limit is {}",
            limits.max_rows
        )));
    }
    Ok(())
}

/// Reads an Arrow 54.2 IPC stream (`ipc` + `ipc_compression`), validating zero float columns.
pub fn read_arrow_ipc_stream(bytes: &[u8]) -> Result<(SchemaRef, Vec<RecordBatch>), OlapError> {
    if bytes.is_empty() {
        return Err(OlapError::InvalidInput(
            "Arrow IPC stream bytes are empty".to_owned(),
        ));
    }
    let reader = StreamReader::try_new(Cursor::new(bytes), None)
        .map_err(|err| OlapError::QueryFailed(format!("Arrow IPC stream open failed: {err}")))?;
    let schema = reader.schema();
    validate_schema_no_floats(&schema)?;

    let mut budget = BatchBudget::new(InputLimits::DEFAULT);
    let mut batches = Vec::new();
    for batch_res in reader {
        let batch = batch_res.map_err(|err| {
            OlapError::QueryFailed(format!("Arrow IPC batch decode error: {err}"))
        })?;
        budget.admit(&batch)?;
        batches.push(batch);
    }
    Ok((schema, batches))
}

/// Reads an in-memory Parquet (ZSTD / uncompressed) byte slice, validating zero float columns
/// and enforcing [`InputLimits::DEFAULT`].
pub fn read_parquet_bytes(bytes: &[u8]) -> Result<(SchemaRef, Vec<RecordBatch>), OlapError> {
    read_parquet_bytes_with_limits(bytes, InputLimits::DEFAULT)
}

/// [`read_parquet_bytes`] with explicit row and decoded-size limits.
pub fn read_parquet_bytes_with_limits(
    bytes: &[u8],
    limits: InputLimits,
) -> Result<(SchemaRef, Vec<RecordBatch>), OlapError> {
    if bytes.len() < 8 || &bytes[..4] != b"PAR1" || &bytes[bytes.len() - 4..] != b"PAR1" {
        return Err(OlapError::QueryFailed(
            "Parquet payload missing PAR1 magic header/footer".to_owned(),
        ));
    }
    let builder =
        ParquetRecordBatchReaderBuilder::try_new(Bytes::copy_from_slice(bytes)).map_err(|err| {
            OlapError::QueryFailed(format!("Parquet bytes reader init failed: {err}"))
        })?;
    let schema = Arc::clone(builder.schema());
    validate_schema_no_floats(&schema)?;
    check_declared_rows(builder.metadata().file_metadata().num_rows(), limits)?;

    let reader = builder
        .build()
        .map_err(|err| OlapError::QueryFailed(format!("Parquet reader build failed: {err}")))?;
    let mut budget = BatchBudget::new(limits);
    let mut batches = Vec::new();
    for batch_res in reader {
        let batch = batch_res
            .map_err(|err| OlapError::QueryFailed(format!("Parquet batch read failed: {err}")))?;
        budget.admit(&batch)?;
        batches.push(batch);
    }
    Ok((schema, batches))
}

/// Reads either an Arrow 54.2 IPC stream or Parquet (ZSTD) bytes (explicit `input_format` or
/// automatic `PAR1` magic detection), enforcing Zero-Float validation on both formats.
pub fn read_arrow_or_parquet_bytes(
    bytes: &[u8],
    input_format: Option<&str>,
) -> Result<(SchemaRef, Vec<RecordBatch>), OlapError> {
    if bytes.is_empty() {
        return Err(OlapError::InvalidInput(
            "OLAP input stream bytes are empty".to_owned(),
        ));
    }
    match input_format.map(str::trim) {
        Some(fmt) if fmt.eq_ignore_ascii_case("parquet") => read_parquet_bytes(bytes),
        Some(fmt) if fmt.eq_ignore_ascii_case("arrow_ipc") || fmt.is_empty() => {
            read_arrow_ipc_stream(bytes)
        }
        Some(other) => Err(OlapError::InvalidInput(format!(
            "unsupported OLAP input_format '{other}'; expected 'arrow_ipc' or 'parquet'"
        ))),
        None => {
            if bytes.len() >= 8 && &bytes[..4] == b"PAR1" && &bytes[bytes.len() - 4..] == b"PAR1" {
                read_parquet_bytes(bytes)
            } else {
                read_arrow_ipc_stream(bytes)
            }
        }
    }
}

/// Serializes Arrow `RecordBatch`es into an Arrow 54.2 IPC stream after validating zero floats.
pub fn write_arrow_ipc_stream(
    schema: &SchemaRef,
    batches: &[RecordBatch],
) -> Result<Vec<u8>, OlapError> {
    validate_schema_no_floats(schema)?;
    let mut out = Vec::new();
    {
        let mut writer = StreamWriter::try_new(&mut out, schema).map_err(|err| {
            OlapError::QueryFailed(format!("Arrow IPC StreamWriter init failed: {err}"))
        })?;
        for batch in batches {
            writer.write(batch).map_err(|err| {
                OlapError::QueryFailed(format!("Arrow IPC StreamWriter write failed: {err}"))
            })?;
        }
        writer.finish().map_err(|err| {
            OlapError::QueryFailed(format!("Arrow IPC StreamWriter finish failed: {err}"))
        })?;
    }
    Ok(out)
}

/// Writes Arrow `RecordBatch`es into a Parquet (ZSTD) buffer after validating zero floats.
pub fn write_parquet_zstd_bytes(
    schema: &SchemaRef,
    batches: &[RecordBatch],
) -> Result<Vec<u8>, OlapError> {
    validate_schema_no_floats(schema)?;
    let zstd_level = ZstdLevel::try_new(3).map_err(|err| {
        OlapError::QueryFailed(format!("failed to construct Parquet ZSTD level: {err}"))
    })?;
    let props = WriterProperties::builder()
        .set_compression(Compression::ZSTD(zstd_level))
        .build();
    let mut out = Vec::new();
    {
        let mut writer =
            ArrowWriter::try_new(&mut out, Arc::clone(schema), Some(props)).map_err(|err| {
                OlapError::QueryFailed(format!("Parquet ArrowWriter init failed: {err}"))
            })?;
        for batch in batches {
            writer.write(batch).map_err(|err| {
                OlapError::QueryFailed(format!("Parquet ArrowWriter write failed: {err}"))
            })?;
        }
        writer.close().map_err(|err| {
            OlapError::QueryFailed(format!("Parquet ArrowWriter close failed: {err}"))
        })?;
    }
    Ok(out)
}

/// Reads a Parquet (ZSTD) file from disk, validating zero float columns.
pub fn read_parquet_file(path: &Path) -> Result<(SchemaRef, Vec<RecordBatch>), OlapError> {
    let limits = InputLimits::DEFAULT;
    let file = File::open(path).map_err(|err| {
        OlapError::QueryFailed(format!(
            "failed to open Parquet file '{}': {err}",
            path.display()
        ))
    })?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)
        .map_err(|err| OlapError::QueryFailed(format!("Parquet reader init failed: {err}")))?;
    let schema = Arc::clone(builder.schema());
    validate_schema_no_floats(&schema)?;
    check_declared_rows(builder.metadata().file_metadata().num_rows(), limits)?;

    let reader = builder
        .build()
        .map_err(|err| OlapError::QueryFailed(format!("Parquet reader build failed: {err}")))?;
    let mut budget = BatchBudget::new(limits);
    let mut batches = Vec::new();
    for batch_res in reader {
        let batch = batch_res
            .map_err(|err| OlapError::QueryFailed(format!("Parquet batch read failed: {err}")))?;
        budget.admit(&batch)?;
        batches.push(batch);
    }
    Ok((schema, batches))
}
