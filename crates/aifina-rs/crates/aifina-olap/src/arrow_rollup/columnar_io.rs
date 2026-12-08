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

    let mut batches = Vec::new();
    for batch_res in reader {
        let batch = batch_res.map_err(|err| {
            OlapError::QueryFailed(format!("Arrow IPC batch decode error: {err}"))
        })?;
        batches.push(batch);
    }
    Ok((schema, batches))
}

/// Reads an in-memory Parquet (ZSTD / uncompressed) byte slice, validating zero float columns.
pub fn read_parquet_bytes(bytes: &[u8]) -> Result<(SchemaRef, Vec<RecordBatch>), OlapError> {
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

    let reader = builder
        .build()
        .map_err(|err| OlapError::QueryFailed(format!("Parquet reader build failed: {err}")))?;
    let mut batches = Vec::new();
    for batch_res in reader {
        let batch = batch_res
            .map_err(|err| OlapError::QueryFailed(format!("Parquet batch read failed: {err}")))?;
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

    let reader = builder
        .build()
        .map_err(|err| OlapError::QueryFailed(format!("Parquet reader build failed: {err}")))?;
    let mut batches = Vec::new();
    for batch_res in reader {
        let batch = batch_res
            .map_err(|err| OlapError::QueryFailed(format!("Parquet batch read failed: {err}")))?;
        batches.push(batch);
    }
    Ok((schema, batches))
}
