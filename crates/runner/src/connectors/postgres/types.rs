//! Binary wire-format decoding/encoding for PostgreSQL types with zero precision loss.

use std::{
    error::Error as StdError,
    fmt::Write as _,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

use bytes::BytesMut;
use data2dash_protocol::sources::CanonicalType;
use time::{
    Date, OffsetDateTime, PrimitiveDateTime, Time,
    format_description::well_known::{Iso8601, Rfc3339},
};
use tokio_postgres::{
    Row,
    types::{FromSql, IsNull, Kind, ToSql, Type, to_sql_checked},
};
use uuid::Uuid;

use super::tls::map_driver_error;
use crate::connectors::{
    CellValue, ConnectorError, JsonRowWriter, QueryParam, RowBudgetExceeded, result::MAX_LINE_BYTES,
};

const UNIX_EPOCH_PG_OFFSET_DAYS: i64 = 10_957;
const USECS_PER_DAY: i64 = 86_400_000_000;
const MAX_ARRAY_MEM_BYTES: usize = 96 * 1024 * 1024;
const MAX_PREVIEW_ARRAY_NODES: usize = 256 * 1024;

#[derive(Debug)]
pub struct ArrayTooLargeError;

impl std::fmt::Display for ArrayTooLargeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PostgreSQL array exceeds the maximum row byte limit")
    }
}

impl StdError for ArrayTooLargeError {}

fn min_elem_json_bytes(elem_ty: &Type, wire_len: usize) -> usize {
    match elem_ty.kind() {
        Kind::Domain(base) => min_elem_json_bytes(base, wire_len),
        Kind::Array(_) => 2,
        Kind::Enum(_) => 2usize.saturating_add(wire_len),
        _ => match *elem_ty {
            Type::BOOL => 4,
            Type::INT2 | Type::INT4 | Type::INT8 | Type::OID | Type::FLOAT4 | Type::FLOAT8 => 3,
            Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::XML | Type::UNKNOWN => {
                2usize.saturating_add(wire_len)
            }
            Type::BYTEA => 2usize.saturating_add((wire_len / 3).saturating_mul(4)),
            _ if elem_ty.name() == "citext" => 2usize.saturating_add(wire_len),
            _ => 2,
        },
    }
}

#[must_use]
pub fn canonical_type_for(ty: &Type) -> CanonicalType {
    match ty.kind() {
        Kind::Domain(base) => canonical_type_for(base),
        Kind::Array(_) => CanonicalType::Array,
        Kind::Enum(_) => CanonicalType::Text,
        _ => match *ty {
            Type::BOOL => CanonicalType::Boolean,
            Type::INT2 | Type::INT4 | Type::INT8 | Type::OID => CanonicalType::Int64,
            Type::FLOAT4 | Type::FLOAT8 => CanonicalType::Float64,
            Type::NUMERIC => CanonicalType::Decimal,
            Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::XML | Type::CHAR => {
                CanonicalType::Text
            }
            Type::DATE => CanonicalType::Date,
            Type::TIME | Type::TIMETZ => CanonicalType::Time,
            Type::TIMESTAMP => CanonicalType::Timestamp,
            Type::TIMESTAMPTZ => CanonicalType::TimestampTz,
            Type::UUID => CanonicalType::Uuid,
            Type::JSON | Type::JSONB => CanonicalType::Json,
            Type::BYTEA => CanonicalType::Binary,
            _ if ty.name() == "citext" => CanonicalType::Text,
            _ => CanonicalType::Unknown,
        },
    }
}

/// Extracts `(precision, scale)` from a PostgreSQL column type modifier when known.
#[must_use]
pub fn numeric_precision_scale(ty: &Type, type_modifier: i32) -> (Option<u32>, Option<i32>) {
    match ty.kind() {
        Kind::Domain(base) => numeric_precision_scale(base, type_modifier),
        _ if *ty == Type::NUMERIC && type_modifier >= 4 => {
            let adjusted = type_modifier - 4;
            let precision = u32::try_from((adjusted >> 16) & 0xFFFF)
                .ok()
                .filter(|&p| p > 0);
            // PostgreSQL stores numeric scale as an 11-bit signed two's-complement integer.
            let scale = ((adjusted & 0x7FF) ^ 1024) - 1024;
            (precision, Some(scale))
        }
        _ => (None, None),
    }
}

/// Keeps the shortest decimal text of a `FLOAT4`: 0.1 stays 0.1, not 0.10000000149011612.
fn widen_float(value: f32) -> f64 {
    if value.is_finite() {
        value
            .to_string()
            .parse()
            .unwrap_or_else(|_| f64::from(value))
    } else {
        f64::from(value)
    }
}

/// Returns `true` when we have an exact binary decoder for `ty`; otherwise the caller casts the
/// column to `::text` on the PostgreSQL side so unknown/locale-sensitive types arrive as text.
#[must_use]
pub fn is_directly_decodable(ty: &Type) -> bool {
    match ty.kind() {
        Kind::Domain(base) => is_directly_decodable(base),
        Kind::Array(elem) => is_directly_decodable(elem),
        Kind::Enum(_) => true,
        _ => {
            matches!(
                *ty,
                Type::BOOL
                    | Type::INT2
                    | Type::INT4
                    | Type::INT8
                    | Type::OID
                    | Type::CHAR
                    | Type::FLOAT4
                    | Type::FLOAT8
                    | Type::NUMERIC
                    | Type::TEXT
                    | Type::VARCHAR
                    | Type::BPCHAR
                    | Type::NAME
                    | Type::XML
                    | Type::UNKNOWN
                    | Type::DATE
                    | Type::TIME
                    | Type::TIMETZ
                    | Type::TIMESTAMP
                    | Type::TIMESTAMPTZ
                    | Type::UUID
                    | Type::JSON
                    | Type::JSONB
                    | Type::BYTEA
                    | Type::INET
                    | Type::CIDR
                    | Type::MACADDR
                    | Type::BIT
                    | Type::VARBIT
            ) || matches!(ty.name(), "citext" | "macaddr8")
        }
    }
}

/// Zero-copy view of one PostgreSQL column value inside a [`Row`]'s wire buffer.
struct RawPgCell<'a>(Option<&'a [u8]>);

impl<'a> FromSql<'a> for RawPgCell<'a> {
    fn from_sql(_ty: &Type, raw: &'a [u8]) -> Result<Self, Box<dyn StdError + Sync + Send>> {
        Ok(Self(Some(raw)))
    }

    fn from_sql_null(_ty: &Type) -> Result<Self, Box<dyn StdError + Sync + Send>> {
        Ok(Self(None))
    }

    fn accepts(_ty: &Type) -> bool {
        true
    }
}

#[derive(Debug)]
enum PgWriteError {
    Budget,
    Decode,
}

impl From<RowBudgetExceeded> for PgWriteError {
    fn from(_: RowBudgetExceeded) -> Self {
        Self::Budget
    }
}

/// Decodes one PostgreSQL [`Row`] straight into compact JSON (`[c0,c1,...]\n`) inside `buf`,
/// stopping immediately if writing the next byte would exceed `max_bytes`. Never allocates a
/// [`CellValue`] tree for scalars or arrays.
pub fn decode_row_to_json(
    row: &Row,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> Result<Result<(), RowBudgetExceeded>, ConnectorError> {
    let mut writer = match JsonRowWriter::begin(buf, max_bytes) {
        Ok(w) => w,
        Err(exceeded) => return Ok(Err(exceeded)),
    };
    let cols = row.columns();
    for (idx, col) in cols.iter().enumerate() {
        if writer.begin_cell().is_err() {
            return Ok(Err(RowBudgetExceeded));
        }
        let cell = row
            .try_get::<_, RawPgCell<'_>>(idx)
            .map_err(|err| map_driver_error(&err))?;
        match cell.0 {
            None => {
                if writer.write_null().is_err() {
                    return Ok(Err(RowBudgetExceeded));
                }
            }
            Some(raw) => match write_pg_value_to_json(col.type_(), raw, &mut writer) {
                Ok(()) => {}
                Err(PgWriteError::Budget) => return Ok(Err(RowBudgetExceeded)),
                Err(PgWriteError::Decode) => {
                    return Err(ConnectorError::new(
                        data2dash_protocol::sources::ConnectorErrorCode::Internal,
                        "cannot decode PostgreSQL column value",
                    ));
                }
            },
        }
    }
    match writer.finish() {
        Ok(_) => Ok(Ok(())),
        Err(exceeded) => Ok(Err(exceeded)),
    }
}

fn write_pg_value_to_json(
    mut ty: &Type,
    raw: &[u8],
    writer: &mut JsonRowWriter<'_>,
) -> Result<(), PgWriteError> {
    while let Kind::Domain(base) = ty.kind() {
        ty = base;
    }
    match ty.kind() {
        Kind::Enum(_) => {
            let text = std::str::from_utf8(raw).map_err(|_| PgWriteError::Decode)?;
            writer.write_str(text)?;
            return Ok(());
        }
        Kind::Array(elem) => return write_pg_array_to_json(elem, raw, writer),
        _ => {}
    }

    match *ty {
        Type::BOOL => {
            let v = bool::from_sql(ty, raw).map_err(|_| PgWriteError::Decode)?;
            writer.write_bool(v)?;
        }
        Type::INT2 => {
            let v = i16::from_sql(ty, raw).map_err(|_| PgWriteError::Decode)?;
            writer.write_i64(i64::from(v))?;
        }
        Type::INT4 => {
            let v = i32::from_sql(ty, raw).map_err(|_| PgWriteError::Decode)?;
            writer.write_i64(i64::from(v))?;
        }
        Type::INT8 => {
            let v = i64::from_sql(ty, raw).map_err(|_| PgWriteError::Decode)?;
            writer.write_i64(v)?;
        }
        Type::OID => {
            let v = u32::from_sql(ty, raw).map_err(|_| PgWriteError::Decode)?;
            writer.write_i64(i64::from(v))?;
        }
        Type::CHAR => {
            let v = i8::from_sql(ty, raw).map_err(|_| PgWriteError::Decode)?;
            if v == 0 {
                writer.write_str("")?;
            } else {
                let mut utf8 = [0u8; 4];
                let s = char::from(v as u8).encode_utf8(&mut utf8);
                writer.write_str(s)?;
            }
        }
        Type::FLOAT4 => {
            let v = widen_float(f32::from_sql(ty, raw).map_err(|_| PgWriteError::Decode)?);
            writer.write_f64(v)?;
        }
        Type::FLOAT8 => {
            let v = f64::from_sql(ty, raw).map_err(|_| PgWriteError::Decode)?;
            writer.write_f64(v)?;
        }
        Type::NUMERIC => {
            let s = decode_numeric(raw).map_err(|_| PgWriteError::Decode)?;
            writer.write_str(&s)?;
        }
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::XML | Type::UNKNOWN => {
            let s = std::str::from_utf8(raw).map_err(|_| PgWriteError::Decode)?;
            writer.write_str(s)?;
        }
        Type::DATE => {
            let s = decode_date(raw).map_err(|_| PgWriteError::Decode)?;
            writer.write_str(&s)?;
        }
        Type::TIME => {
            let s = decode_time(raw).map_err(|_| PgWriteError::Decode)?;
            writer.write_str(&s)?;
        }
        Type::TIMETZ => {
            let s = decode_timetz(raw).map_err(|_| PgWriteError::Decode)?;
            writer.write_str(&s)?;
        }
        Type::TIMESTAMP => {
            let s = decode_timestamp(raw).map_err(|_| PgWriteError::Decode)?;
            writer.write_str(&s)?;
        }
        Type::TIMESTAMPTZ => {
            let s = decode_timestamptz(raw).map_err(|_| PgWriteError::Decode)?;
            writer.write_str(&s)?;
        }
        Type::UUID => {
            let u = Uuid::from_sql(ty, raw).map_err(|_| PgWriteError::Decode)?;
            writer.write_uuid(u)?;
        }
        Type::JSON => {
            let text = std::str::from_utf8(raw).map_err(|_| PgWriteError::Decode)?;
            writer.write_str(text)?;
        }
        Type::JSONB => {
            if raw.first() != Some(&1) {
                return Err(PgWriteError::Decode);
            }
            let text = std::str::from_utf8(&raw[1..]).map_err(|_| PgWriteError::Decode)?;
            writer.write_str(text)?;
        }
        Type::BYTEA => {
            writer.write_base64(raw)?;
        }
        Type::INET | Type::CIDR => {
            let s = decode_inet(raw, *ty == Type::CIDR).map_err(|_| PgWriteError::Decode)?;
            writer.write_str(&s)?;
        }
        Type::MACADDR => {
            let s = decode_mac(raw, 6).map_err(|_| PgWriteError::Decode)?;
            writer.write_str(&s)?;
        }
        Type::BIT | Type::VARBIT => {
            let s = decode_bit(raw).map_err(|_| PgWriteError::Decode)?;
            writer.write_str(&s)?;
        }
        _ if ty.name() == "citext" => {
            let s = std::str::from_utf8(raw).map_err(|_| PgWriteError::Decode)?;
            writer.write_str(s)?;
        }
        _ if ty.name() == "macaddr8" => {
            let s = decode_mac(raw, 8).map_err(|_| PgWriteError::Decode)?;
            writer.write_str(&s)?;
        }
        _ => match std::str::from_utf8(raw) {
            Ok(text) => writer.write_str(text)?,
            Err(_) => return Err(PgWriteError::Decode),
        },
    }
    Ok(())
}

/// Streams a PostgreSQL binary array of up to 6 dimensions straight into `writer` with O(1) stack
/// space, counting every bracket, comma, quote, and element against the row byte budget.
fn write_pg_array_to_json(
    elem_ty: &Type,
    raw: &[u8],
    writer: &mut JsonRowWriter<'_>,
) -> Result<(), PgWriteError> {
    if raw.len() < 12 {
        return Err(PgWriteError::Decode);
    }
    let ndim = i32::from_be_bytes(raw[0..4].try_into().map_err(|_| PgWriteError::Decode)?);
    if !(0..=MAX_PG_ARRAY_DIMS).contains(&ndim) {
        return Err(PgWriteError::Decode);
    }
    let ndim = ndim as usize;
    if ndim == 0 {
        writer.push_bytes(b"[]")?;
        return Ok(());
    }
    let header_end = 12usize
        .checked_add(ndim.checked_mul(8).ok_or(PgWriteError::Decode)?)
        .ok_or(PgWriteError::Decode)?;
    if raw.len() < header_end {
        return Err(PgWriteError::Decode);
    }

    let mut dims = [0usize; 6];
    let mut total_elems: usize = 1;
    for (d, slot) in dims.iter_mut().enumerate().take(ndim) {
        let offset = 12 + d * 8;
        let dim_len = i32::from_be_bytes(
            raw[offset..offset + 4]
                .try_into()
                .map_err(|_| PgWriteError::Decode)?,
        );
        if dim_len < 0 {
            return Err(PgWriteError::Decode);
        }
        let dim_len = dim_len as usize;
        total_elems = total_elems
            .checked_mul(dim_len)
            .ok_or(PgWriteError::Decode)?;
        *slot = dim_len;
    }

    if total_elems == 0 {
        writer.push_bytes(b"[]")?;
        return Ok(());
    }

    let max_possible_elems = (raw.len() - header_end) / 4;
    if total_elems > max_possible_elems {
        return Err(PgWriteError::Decode);
    }

    let mut coords = [0usize; 6];
    let mut pos = header_end;
    for elem_idx in 0..total_elems {
        if elem_idx == 0 {
            for _ in 0..ndim {
                writer.push_byte(b'[')?;
            }
        } else {
            writer.push_byte(b',')?;
            let mut open = 0usize;
            for d in (0..ndim).rev() {
                if coords[d] == 0 {
                    open += 1;
                } else {
                    break;
                }
            }
            for _ in 0..open {
                writer.push_byte(b'[')?;
            }
        }

        if pos + 4 > raw.len() {
            return Err(PgWriteError::Decode);
        }
        let len = i32::from_be_bytes(
            raw[pos..pos + 4]
                .try_into()
                .map_err(|_| PgWriteError::Decode)?,
        );
        pos += 4;
        if len < 0 {
            writer.write_null()?;
        } else {
            let len = len as usize;
            if pos + len > raw.len() {
                return Err(PgWriteError::Decode);
            }
            write_pg_value_to_json(elem_ty, &raw[pos..pos + len], writer)?;
            pos += len;
        }

        for d in (0..ndim).rev() {
            coords[d] += 1;
            if coords[d] < dims[d] {
                break;
            }
            writer.push_byte(b']')?;
            coords[d] = 0;
        }
    }
    Ok(())
}

pub fn decode_row_cells(row: &Row) -> Result<Vec<CellValue>, ConnectorError> {
    let mut cells = Vec::with_capacity(row.len());
    for idx in 0..row.len() {
        let cell = row
            .try_get::<_, DecodedCell>(idx)
            .map_err(|err| map_driver_error(&err))?;
        cells.push(cell.0);
    }
    Ok(cells)
}

struct DecodedCell(CellValue);

impl<'a> FromSql<'a> for DecodedCell {
    fn from_sql(ty: &Type, raw: &'a [u8]) -> Result<Self, Box<dyn StdError + Sync + Send>> {
        decode_value(ty, raw).map(DecodedCell)
    }

    fn from_sql_null(_ty: &Type) -> Result<Self, Box<dyn StdError + Sync + Send>> {
        Ok(DecodedCell(CellValue::Null))
    }

    fn accepts(_ty: &Type) -> bool {
        true
    }
}

fn decode_value(mut ty: &Type, raw: &[u8]) -> Result<CellValue, Box<dyn StdError + Sync + Send>> {
    while let Kind::Domain(base) = ty.kind() {
        ty = base;
    }
    match ty.kind() {
        Kind::Enum(_) => {
            let text = std::str::from_utf8(raw)?.to_owned();
            return Ok(CellValue::Text(text));
        }
        Kind::Array(elem) => return decode_array(elem, raw),
        _ => {}
    }

    match *ty {
        Type::BOOL => Ok(CellValue::Boolean(bool::from_sql(ty, raw)?)),
        Type::INT2 => Ok(CellValue::Int64(i64::from(i16::from_sql(ty, raw)?))),
        Type::INT4 => Ok(CellValue::Int64(i64::from(i32::from_sql(ty, raw)?))),
        Type::INT8 => Ok(CellValue::Int64(i64::from_sql(ty, raw)?)),
        Type::OID => Ok(CellValue::Int64(i64::from(u32::from_sql(ty, raw)?))),
        Type::CHAR => {
            let v = i8::from_sql(ty, raw)?;
            if v == 0 {
                Ok(CellValue::Text(String::new()))
            } else {
                Ok(CellValue::Text(char::from(v as u8).to_string()))
            }
        }
        Type::FLOAT4 => Ok(CellValue::Float64(widen_float(f32::from_sql(ty, raw)?))),
        Type::FLOAT8 => Ok(CellValue::Float64(f64::from_sql(ty, raw)?)),
        Type::NUMERIC => Ok(CellValue::Decimal(decode_numeric(raw)?)),
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::XML | Type::UNKNOWN => {
            Ok(CellValue::Text(String::from_sql(ty, raw)?))
        }
        Type::DATE => Ok(CellValue::Date(decode_date(raw)?)),
        Type::TIME => Ok(CellValue::Time(decode_time(raw)?)),
        Type::TIMETZ => Ok(CellValue::Time(decode_timetz(raw)?)),
        Type::TIMESTAMP => Ok(CellValue::Timestamp(decode_timestamp(raw)?)),
        Type::TIMESTAMPTZ => Ok(CellValue::TimestampTz(decode_timestamptz(raw)?)),
        Type::UUID => Ok(CellValue::Uuid(Uuid::from_sql(ty, raw)?)),
        Type::JSON => {
            let text = std::str::from_utf8(raw)?.to_owned();
            Ok(CellValue::JsonRaw(text))
        }
        Type::JSONB => {
            if raw.first() != Some(&1) {
                return Err("unsupported jsonb binary format version".into());
            }
            let text = std::str::from_utf8(&raw[1..])?.to_owned();
            Ok(CellValue::JsonRaw(text))
        }
        Type::BYTEA => Ok(CellValue::Bytes(Vec::<u8>::from_sql(ty, raw)?)),
        Type::INET | Type::CIDR => Ok(CellValue::Text(decode_inet(raw, *ty == Type::CIDR)?)),
        Type::MACADDR => Ok(CellValue::Text(decode_mac(raw, 6)?)),
        Type::BIT | Type::VARBIT => Ok(CellValue::Text(decode_bit(raw)?)),
        _ if ty.name() == "citext" => Ok(CellValue::Text(std::str::from_utf8(raw)?.to_owned())),
        _ if ty.name() == "macaddr8" => Ok(CellValue::Text(decode_mac(raw, 8)?)),
        _ => match std::str::from_utf8(raw) {
            Ok(text) => Ok(CellValue::Text(text.to_owned())),
            Err(_) => Err("unsupported binary PostgreSQL type".into()),
        },
    }
}

/// Decodes PostgreSQL binary `NUMERIC` into a full-precision decimal string (`NaN`, `Infinity`,
/// `-Infinity`, or exact arbitrary-precision digits preserving `dscale`).
pub fn decode_numeric(raw: &[u8]) -> Result<String, Box<dyn StdError + Sync + Send>> {
    if raw.len() < 8 {
        return Err("invalid numeric header".into());
    }
    let ndigits = u16::from_be_bytes([raw[0], raw[1]]) as usize;
    let weight = i16::from_be_bytes([raw[2], raw[3]]);
    let sign = u16::from_be_bytes([raw[4], raw[5]]);
    let dscale = (u16::from_be_bytes([raw[6], raw[7]]) & 0x3FFF) as usize;

    match sign {
        0xC000 => return Ok("NaN".to_owned()),
        0xD000 => return Ok("Infinity".to_owned()),
        0xF000 => return Ok("-Infinity".to_owned()),
        0x0000 | 0x4000 => {}
        _ => return Err("unknown numeric sign".into()),
    }

    let expected_len = 8 + ndigits * 2;
    if raw.len() != expected_len {
        return Err("invalid numeric digit length".into());
    }
    let mut digits = Vec::with_capacity(ndigits);
    let (digit_pairs, _) = raw[8..].as_chunks::<2>();
    for chunk in digit_pairs {
        let d = u16::from_be_bytes(*chunk);
        if d >= 10_000 {
            return Err("numeric digit out of range".into());
        }
        digits.push(d);
    }

    let mut out = String::new();
    if sign == 0x4000 {
        out.push('-');
    }

    if weight < 0 {
        out.push('0');
    } else {
        let int_groups = (weight as usize) + 1;
        for idx in 0..int_groups {
            let d = digits.get(idx).copied().unwrap_or(0);
            if idx == 0 {
                let _ = write!(out, "{d}");
            } else {
                let _ = write!(out, "{d:04}");
            }
        }
    }

    if dscale > 0 {
        out.push('.');
        let frac_groups = dscale.div_ceil(4);
        let mut frac = String::with_capacity(frac_groups * 4);
        for f_idx in 0..frac_groups {
            let w = -1_i32 - (f_idx as i32);
            let k = i32::from(weight) - w;
            let d = if k >= 0 {
                digits.get(k as usize).copied().unwrap_or(0)
            } else {
                0
            };
            let _ = write!(frac, "{d:04}");
        }
        frac.truncate(dscale);
        out.push_str(&frac);
    }

    Ok(out)
}

/// Converts days since the Unix epoch (`1970-01-01`) into proleptic Gregorian `(year, month, day)`.
/// Astronomical year `0` corresponds to `1 BC`, `-1` to `2 BC`, and so on.
fn civil_from_unix_days(unix_days: i64) -> (i64, u8, u8) {
    let z = unix_days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u8, d as u8)
}

fn format_civil_date(year: i64, month: u8, day: u8) -> (String, bool) {
    if year <= 0 {
        let bc_year = 1 - year;
        (format!("{bc_year:04}-{month:02}-{day:02}"), true)
    } else {
        (format!("{year:04}-{month:02}-{day:02}"), false)
    }
}

fn format_time_usecs(usecs: i64) -> Result<String, Box<dyn StdError + Sync + Send>> {
    if !(0..=USECS_PER_DAY).contains(&usecs) {
        return Err("time microseconds out of range".into());
    }
    let total_secs = usecs / 1_000_000;
    let micros = (usecs % 1_000_000) as u32;
    let hour = total_secs / 3600;
    let minute = (total_secs % 3600) / 60;
    let second = total_secs % 60;
    if micros == 0 {
        Ok(format!("{hour:02}:{minute:02}:{second:02}"))
    } else {
        let base = format!("{hour:02}:{minute:02}:{second:02}.{micros:06}");
        Ok(base.trim_end_matches('0').to_owned())
    }
}

fn decode_date(raw: &[u8]) -> Result<String, Box<dyn StdError + Sync + Send>> {
    if raw.len() != 4 {
        return Err("invalid date payload".into());
    }
    let pg_days = i32::from_be_bytes(raw.try_into()?);
    if pg_days == i32::MAX {
        return Ok("infinity".to_owned());
    }
    if pg_days == i32::MIN {
        return Ok("-infinity".to_owned());
    }
    let (year, month, day) = civil_from_unix_days(i64::from(pg_days) + UNIX_EPOCH_PG_OFFSET_DAYS);
    let (date, is_bc) = format_civil_date(year, month, day);
    if is_bc {
        Ok(format!("{date} BC"))
    } else {
        Ok(date)
    }
}

fn decode_time(raw: &[u8]) -> Result<String, Box<dyn StdError + Sync + Send>> {
    if raw.len() != 8 {
        return Err("invalid time payload".into());
    }
    let usecs = i64::from_be_bytes(raw.try_into()?);
    format_time_usecs(usecs)
}

fn decode_timetz(raw: &[u8]) -> Result<String, Box<dyn StdError + Sync + Send>> {
    if raw.len() != 12 {
        return Err("invalid timetz payload".into());
    }
    let usecs = i64::from_be_bytes(raw[0..8].try_into()?);
    let zone_west_secs = i32::from_be_bytes(raw[8..12].try_into()?);
    let time_str = format_time_usecs(usecs)?;

    // PostgreSQL stores tz offset as seconds west of UTC; ISO 8601 uses east of UTC.
    let east_secs = -i64::from(zone_west_secs);
    let sign = if east_secs >= 0 { '+' } else { '-' };
    let abs = east_secs.unsigned_abs();
    let tz_h = abs / 3600;
    let tz_m = (abs % 3600) / 60;
    let tz_s = abs % 60;
    if tz_s == 0 {
        Ok(format!("{time_str}{sign}{tz_h:02}:{tz_m:02}"))
    } else {
        Ok(format!("{time_str}{sign}{tz_h:02}:{tz_m:02}:{tz_s:02}"))
    }
}

fn decode_timestamp_parts(
    raw: &[u8],
    suffix: &str,
) -> Result<String, Box<dyn StdError + Sync + Send>> {
    if raw.len() != 8 {
        return Err("invalid timestamp payload".into());
    }
    let usecs = i64::from_be_bytes(raw.try_into()?);
    if usecs == i64::MAX {
        return Ok("infinity".to_owned());
    }
    if usecs == i64::MIN {
        return Ok("-infinity".to_owned());
    }
    let pg_days = usecs.div_euclid(USECS_PER_DAY);
    let time_usecs = usecs.rem_euclid(USECS_PER_DAY);
    let (year, month, day) = civil_from_unix_days(pg_days + UNIX_EPOCH_PG_OFFSET_DAYS);
    let (date, is_bc) = format_civil_date(year, month, day);
    let time = format_time_usecs(time_usecs)?;
    if is_bc {
        Ok(format!("{date}T{time}{suffix} BC"))
    } else {
        Ok(format!("{date}T{time}{suffix}"))
    }
}

fn decode_timestamp(raw: &[u8]) -> Result<String, Box<dyn StdError + Sync + Send>> {
    decode_timestamp_parts(raw, "")
}

fn decode_timestamptz(raw: &[u8]) -> Result<String, Box<dyn StdError + Sync + Send>> {
    decode_timestamp_parts(raw, "Z")
}

fn decode_inet(raw: &[u8], is_cidr: bool) -> Result<String, Box<dyn StdError + Sync + Send>> {
    if raw.len() < 4 {
        return Err("invalid inet payload".into());
    }
    let family = raw[0];
    let mask = raw[1];
    let addr_len = raw[3] as usize;
    if raw.len() != 4 + addr_len {
        return Err("invalid inet address length".into());
    }
    let (ip, max_mask) = match family {
        2 if addr_len == 4 => {
            let bytes: [u8; 4] = raw[4..8].try_into()?;
            (IpAddr::V4(Ipv4Addr::from(bytes)), 32u8)
        }
        3 if addr_len == 16 => {
            let bytes: [u8; 16] = raw[4..20].try_into()?;
            (IpAddr::V6(Ipv6Addr::from(bytes)), 128u8)
        }
        _ => return Err("unsupported inet address family".into()),
    };
    if is_cidr || mask != max_mask {
        Ok(format!("{ip}/{mask}"))
    } else {
        Ok(ip.to_string())
    }
}

fn decode_mac(raw: &[u8], expected: usize) -> Result<String, Box<dyn StdError + Sync + Send>> {
    if raw.len() != expected {
        return Err("invalid macaddr length".into());
    }
    let mut parts = Vec::with_capacity(expected);
    for b in raw {
        parts.push(format!("{b:02x}"));
    }
    Ok(parts.join(":"))
}

fn decode_bit(raw: &[u8]) -> Result<String, Box<dyn StdError + Sync + Send>> {
    if raw.len() < 4 {
        return Err("invalid bit string".into());
    }
    let nbits = i32::from_be_bytes(raw[0..4].try_into()?);
    if nbits < 0 {
        return Err("negative bit string length".into());
    }
    let nbits = nbits as usize;
    let payload = &raw[4..];
    if payload.len() < nbits.div_ceil(8) {
        return Err("truncated bit string".into());
    }
    let mut out = String::with_capacity(nbits);
    for idx in 0..nbits {
        let byte = payload[idx / 8];
        let bit = (byte >> (7 - (idx % 8))) & 1;
        out.push(if bit == 1 { '1' } else { '0' });
    }
    Ok(out)
}

const MAX_PG_ARRAY_DIMS: i32 = 6;

pub fn decode_array(
    elem_ty: &Type,
    raw: &[u8],
) -> Result<CellValue, Box<dyn StdError + Sync + Send>> {
    if raw.len() < 12 {
        return Err("invalid array header".into());
    }
    let ndim = i32::from_be_bytes(raw[0..4].try_into()?);
    if !(0..=MAX_PG_ARRAY_DIMS).contains(&ndim) {
        return Err("invalid array dimensions".into());
    }
    let ndim = ndim as usize;
    if ndim == 0 {
        return Ok(CellValue::Array(Vec::new()));
    }
    let header_end = 12usize
        .checked_add(ndim.checked_mul(8).ok_or("array header overflow")?)
        .ok_or("array header overflow")?;
    if raw.len() < header_end {
        return Err("truncated array dimension header".into());
    }
    let mut dims = Vec::with_capacity(ndim);
    let mut total_elems: usize = 1;
    for d in 0..ndim {
        let offset = 12 + d * 8;
        let dim_len = i32::from_be_bytes(raw[offset..offset + 4].try_into()?);
        if dim_len < 0 {
            return Err("negative array dimension length".into());
        }
        let dim_len = dim_len as usize;
        total_elems = total_elems
            .checked_mul(dim_len)
            .ok_or("array dimension overflow")?;
        dims.push(dim_len);
    }

    // Every element needs at least a 4-byte length prefix in `raw`, so refuse crafted headers
    // naming millions/billions of items before reserving any memory.
    let max_possible_elems = (raw.len() - header_end) / 4;
    if total_elems > max_possible_elems {
        return Err("truncated array payload".into());
    }

    if total_elems.saturating_mul(std::mem::size_of::<CellValue>()) > MAX_ARRAY_MEM_BYTES {
        return Err(Box::new(ArrayTooLargeError));
    }

    // Count all inner array container nodes too so high-dimensional `[3000000,1,1,1,1,1]`
    // payloads never allocate millions of nested `Vec`s in preview paths.
    let mut total_nodes = total_elems;
    let mut prefix_prod = 1usize;
    for &d in dims.iter().take(dims.len().saturating_sub(1)) {
        prefix_prod = prefix_prod.saturating_mul(d);
        total_nodes = total_nodes.saturating_add(prefix_prod);
    }
    if total_nodes > MAX_PREVIEW_ARRAY_NODES {
        return Err(Box::new(ArrayTooLargeError));
    }

    // Pre-scan element lengths with zero heap allocation so NULLs (`null,` = 5 bytes) and
    // scalar items exceeding MAX_LINE_BYTES fail before reserving `Vec<CellValue>`.
    let mut scan_pos = header_end;
    let mut min_json_bytes: usize = 2;
    for idx in 0..total_elems {
        if scan_pos + 4 > raw.len() {
            return Err("truncated array element length".into());
        }
        let len = i32::from_be_bytes(raw[scan_pos..scan_pos + 4].try_into()?);
        scan_pos += 4;
        let sep = usize::from(idx > 0);
        if len < 0 {
            min_json_bytes = min_json_bytes.saturating_add(sep + 4);
        } else {
            let len = len as usize;
            if scan_pos + len > raw.len() {
                return Err("truncated array element data".into());
            }
            scan_pos += len;
            min_json_bytes = min_json_bytes.saturating_add(sep + min_elem_json_bytes(elem_ty, len));
        }
        if min_json_bytes > MAX_LINE_BYTES {
            return Err(Box::new(ArrayTooLargeError));
        }
    }

    let mut pos = header_end;
    let mut flat = Vec::with_capacity(total_elems);
    for _ in 0..total_elems {
        if pos + 4 > raw.len() {
            return Err("truncated array element length".into());
        }
        let len = i32::from_be_bytes(raw[pos..pos + 4].try_into()?);
        pos += 4;
        if len < 0 {
            flat.push(CellValue::Null);
            continue;
        }
        let len = len as usize;
        if pos + len > raw.len() {
            return Err("truncated array element data".into());
        }
        let cell = decode_value(elem_ty, &raw[pos..pos + len])?;
        pos += len;
        flat.push(cell);
    }

    if dims.len() == 1 {
        return Ok(CellValue::Array(flat));
    }
    if dims.contains(&0) {
        return Ok(CellValue::Array(Vec::new()));
    }

    let mut current = flat;
    for &dim_len in dims.iter().skip(1).rev() {
        let groups = current.len() / dim_len;
        let mut next = Vec::with_capacity(groups);
        let mut iter = current.into_iter();
        for _ in 0..groups {
            next.push(CellValue::Array(iter.by_ref().take(dim_len).collect()));
        }
        current = next;
    }
    Ok(CellValue::Array(current))
}

/// Wrapper implementing [`ToSql`] for [`QueryParam`] according to the prepared PostgreSQL
/// parameter type.
#[derive(Debug)]
pub struct BoundParam<'a>(pub &'a QueryParam);

impl ToSql for BoundParam<'_> {
    fn to_sql(
        &self,
        ty: &Type,
        out: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn StdError + Sync + Send>> {
        if let Kind::Domain(base) = ty.kind() {
            return self.to_sql(base, out);
        }

        match self.0 {
            QueryParam::Null => Ok(IsNull::Yes),
            QueryParam::Boolean(b) => match *ty {
                Type::BOOL => b.to_sql(ty, out),
                Type::TEXT | Type::VARCHAR | Type::UNKNOWN => {
                    (if *b { "true" } else { "false" }).to_sql(ty, out)
                }
                _ => Err("boolean parameter is incompatible with PostgreSQL column type".into()),
            },
            QueryParam::Int64(n) => match *ty {
                Type::INT2 => i16::try_from(*n)
                    .map_err(|_| "integer parameter out of smallint range")?
                    .to_sql(ty, out),
                Type::INT4 => i32::try_from(*n)
                    .map_err(|_| "integer parameter out of integer range")?
                    .to_sql(ty, out),
                Type::INT8 => n.to_sql(ty, out),
                Type::OID => u32::try_from(*n)
                    .map_err(|_| "integer parameter out of oid range")?
                    .to_sql(ty, out),
                Type::FLOAT4 => (*n as f32).to_sql(ty, out),
                Type::FLOAT8 => (*n as f64).to_sql(ty, out),
                Type::NUMERIC => encode_numeric_from_str(&n.to_string(), out),
                Type::TEXT | Type::VARCHAR | Type::UNKNOWN => n.to_string().to_sql(ty, out),
                _ => Err("integer parameter is incompatible with PostgreSQL column type".into()),
            },
            QueryParam::Float64(f) => match *ty {
                Type::FLOAT4 => (*f as f32).to_sql(ty, out),
                Type::FLOAT8 => f.to_sql(ty, out),
                Type::NUMERIC => encode_numeric_from_str(&f.to_string(), out),
                Type::TEXT | Type::VARCHAR | Type::UNKNOWN => f.to_string().to_sql(ty, out),
                _ => Err("float parameter is incompatible with PostgreSQL column type".into()),
            },
            QueryParam::Decimal(s) => match *ty {
                Type::NUMERIC => encode_numeric_from_str(s.trim(), out),
                Type::TEXT | Type::VARCHAR | Type::UNKNOWN => s.to_sql(ty, out),
                _ => Err("decimal parameter is incompatible with PostgreSQL column type".into()),
            },
            QueryParam::Date(d) => match *ty {
                Type::DATE => d.to_sql(ty, out),
                Type::TEXT | Type::VARCHAR | Type::UNKNOWN => d.to_string().to_sql(ty, out),
                _ => Err("date parameter is incompatible with PostgreSQL column type".into()),
            },
            QueryParam::Timestamp(s) => match *ty {
                Type::TIMESTAMPTZ => OffsetDateTime::parse(s.trim(), &Rfc3339)?.to_sql(ty, out),
                Type::TIMESTAMP => {
                    PrimitiveDateTime::parse(s.trim(), &Iso8601::DATE_TIME)?.to_sql(ty, out)
                }
                Type::TEXT | Type::VARCHAR | Type::UNKNOWN => s.to_sql(ty, out),
                _ => Err("timestamp parameter is incompatible with PostgreSQL column type".into()),
            },
            QueryParam::Text(s) => match *ty {
                Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::UNKNOWN => {
                    s.to_sql(ty, out)
                }
                _ if matches!(ty.kind(), Kind::Enum(_)) || ty.name() == "citext" => {
                    out.extend_from_slice(s.as_bytes());
                    Ok(IsNull::No)
                }
                Type::UUID => Uuid::parse_str(s.trim())?.to_sql(ty, out),
                Type::DATE => {
                    let fmt =
                        time::format_description::parse_borrowed::<2>("[year]-[month]-[day]")?;
                    Date::parse(s.trim(), &fmt)?.to_sql(ty, out)
                }
                Type::TIME => {
                    let fmt = time::format_description::parse_borrowed::<2>(
                        "[hour]:[minute]:[second][optional [.[subsecond]]]",
                    )?;
                    Time::parse(s.trim(), &fmt)?.to_sql(ty, out)
                }
                Type::TIMESTAMPTZ => OffsetDateTime::parse(s.trim(), &Rfc3339)?.to_sql(ty, out),
                Type::TIMESTAMP => {
                    PrimitiveDateTime::parse(s.trim(), &Iso8601::DATE_TIME)?.to_sql(ty, out)
                }
                Type::JSON => {
                    out.extend_from_slice(s.as_bytes());
                    Ok(IsNull::No)
                }
                Type::JSONB => {
                    out.extend_from_slice(&[1u8]);
                    out.extend_from_slice(s.as_bytes());
                    Ok(IsNull::No)
                }
                Type::NUMERIC => encode_numeric_from_str(s.trim(), out),
                Type::INT8 => s.trim().parse::<i64>()?.to_sql(ty, out),
                Type::INT4 => s.trim().parse::<i32>()?.to_sql(ty, out),
                Type::INT2 => s.trim().parse::<i16>()?.to_sql(ty, out),
                Type::FLOAT8 => s.trim().parse::<f64>()?.to_sql(ty, out),
                Type::BOOL => match s.trim().to_ascii_lowercase().as_str() {
                    "true" | "t" | "1" => true.to_sql(ty, out),
                    "false" | "f" | "0" => false.to_sql(ty, out),
                    _ => Err("invalid boolean text parameter".into()),
                },
                _ => Err("text parameter is incompatible with PostgreSQL column type".into()),
            },
            QueryParam::Bytes(bytes) => match *ty {
                Type::BYTEA => bytes.to_sql(ty, out),
                _ => Err("bytes parameter is incompatible with PostgreSQL column type".into()),
            },
        }
    }

    fn accepts(_ty: &Type) -> bool {
        true
    }

    to_sql_checked!();
}

fn encode_numeric_from_str(
    input: &str,
    out: &mut BytesMut,
) -> Result<IsNull, Box<dyn StdError + Sync + Send>> {
    let s = input.trim();
    if s.eq_ignore_ascii_case("nan") {
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&0i16.to_be_bytes());
        out.extend_from_slice(&0xC000u16.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        return Ok(IsNull::No);
    }
    if s.eq_ignore_ascii_case("infinity")
        || s.eq_ignore_ascii_case("+infinity")
        || s.eq_ignore_ascii_case("inf")
    {
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&0i16.to_be_bytes());
        out.extend_from_slice(&0xD000u16.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        return Ok(IsNull::No);
    }
    if s.eq_ignore_ascii_case("-infinity") || s.eq_ignore_ascii_case("-inf") {
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&0i16.to_be_bytes());
        out.extend_from_slice(&0xF000u16.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        return Ok(IsNull::No);
    }

    let (sign, rest) = if let Some(r) = s.strip_prefix('-') {
        (0x4000u16, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (0x0000u16, r)
    } else {
        (0x0000u16, s)
    };

    let (int_part, frac_part) = rest.split_once('.').unwrap_or((rest, ""));
    if (int_part.is_empty() && frac_part.is_empty())
        || !int_part.bytes().all(|b| b.is_ascii_digit())
        || !frac_part.bytes().all(|b| b.is_ascii_digit())
    {
        return Err("invalid numeric parameter".into());
    }

    let dscale = u16::try_from(frac_part.len()).map_err(|_| "numeric scale too large")?;
    let int_trimmed = int_part.trim_start_matches('0');
    let mut int_groups: Vec<u16> = Vec::new();
    if !int_trimmed.is_empty() {
        let pad = (4 - (int_trimmed.len() % 4)) % 4;
        let padded = format!("{}{int_trimmed}", "0".repeat(pad));
        let (chunks, _) = padded.as_bytes().as_chunks::<4>();
        for chunk in chunks {
            int_groups.push(std::str::from_utf8(chunk)?.parse()?);
        }
    }

    let mut frac_groups: Vec<u16> = Vec::new();
    if !frac_part.is_empty() {
        let pad = (4 - (frac_part.len() % 4)) % 4;
        let padded = format!("{frac_part}{}", "0".repeat(pad));
        let (chunks, _) = padded.as_bytes().as_chunks::<4>();
        for chunk in chunks {
            frac_groups.push(std::str::from_utf8(chunk)?.parse()?);
        }
    }

    let mut weight: i16 = if !int_groups.is_empty() {
        (int_groups.len() as i16) - 1
    } else {
        let lead_zeros = frac_groups.iter().take_while(|&&d| d == 0).count();
        frac_groups.drain(..lead_zeros);
        if frac_groups.is_empty() {
            0
        } else {
            -((lead_zeros as i16) + 1)
        }
    };

    let mut digits = int_groups;
    digits.extend(frac_groups);
    while digits.last() == Some(&0) {
        digits.pop();
    }
    if digits.is_empty() {
        weight = 0;
    }

    let ndigits = u16::try_from(digits.len()).map_err(|_| "numeric precision too large")?;
    let final_sign = if digits.is_empty() { 0x0000 } else { sign };

    out.extend_from_slice(&ndigits.to_be_bytes());
    out.extend_from_slice(&weight.to_be_bytes());
    out.extend_from_slice(&final_sign.to_be_bytes());
    out.extend_from_slice(&dscale.to_be_bytes());
    for d in digits {
        out.extend_from_slice(&d.to_be_bytes());
    }
    Ok(IsNull::No)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_vm_hwm_kib() -> usize {
        std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find(|l| l.starts_with("VmHWM:"))
                    .and_then(|l| l.split_whitespace().nth(1))
                    .and_then(|v| v.parse().ok())
            })
            .unwrap_or(0)
    }

    #[test]
    fn array_8m_nulls_fails_before_allocating() {
        let count = 8_000_000usize;
        let mut raw = Vec::with_capacity(20 + count * 4);
        raw.extend_from_slice(&1i32.to_be_bytes()); // ndim = 1
        raw.extend_from_slice(&1i32.to_be_bytes()); // has_null = 1
        raw.extend_from_slice(&23i32.to_be_bytes()); // INT4 oid
        raw.extend_from_slice(&(count as i32).to_be_bytes()); // dim_len
        raw.extend_from_slice(&1i32.to_be_bytes()); // lower_bound
        raw.resize(20 + count * 4, 0xFF); // 8,000,000 * (-1i32) NULLs

        let start_kib = read_vm_hwm_kib();
        let err = decode_array(&Type::INT4, &raw).unwrap_err();
        let delta_kib = read_vm_hwm_kib().saturating_sub(start_kib);
        assert!(
            delta_kib < 16 * 1024,
            "decode_array allocated {delta_kib} KiB before rejecting oversized null array: {err}"
        );
    }

    #[test]
    fn array_over_six_dimensions_is_rejected() {
        let ndim = 7usize;
        let mut raw = Vec::with_capacity(12 + ndim * 8 + 4);
        raw.extend_from_slice(&(ndim as i32).to_be_bytes());
        raw.extend_from_slice(&0i32.to_be_bytes());
        raw.extend_from_slice(&23i32.to_be_bytes());
        for _ in 0..ndim {
            raw.extend_from_slice(&1i32.to_be_bytes()); // dim_len = 1
            raw.extend_from_slice(&1i32.to_be_bytes()); // lower_bound = 1
        }
        raw.extend_from_slice(&4i32.to_be_bytes());
        raw.extend_from_slice(&42i32.to_be_bytes());

        let err = decode_array(&Type::INT4, &raw).unwrap_err();
        assert!(
            err.to_string().contains("dimensions"),
            "unexpected error for >6 dimensions: {err}"
        );

        // 2x3 matrix reshapes iteratively into nested rows.
        let mut mat = Vec::new();
        mat.extend_from_slice(&2i32.to_be_bytes());
        mat.extend_from_slice(&0i32.to_be_bytes());
        mat.extend_from_slice(&23i32.to_be_bytes());
        mat.extend_from_slice(&2i32.to_be_bytes());
        mat.extend_from_slice(&1i32.to_be_bytes());
        mat.extend_from_slice(&3i32.to_be_bytes());
        mat.extend_from_slice(&1i32.to_be_bytes());
        for v in 1..=6i32 {
            mat.extend_from_slice(&4i32.to_be_bytes());
            mat.extend_from_slice(&v.to_be_bytes());
        }
        assert_eq!(
            decode_array(&Type::INT4, &mat).unwrap(),
            CellValue::Array(vec![
                CellValue::Array(vec![
                    CellValue::Int64(1),
                    CellValue::Int64(2),
                    CellValue::Int64(3)
                ]),
                CellValue::Array(vec![
                    CellValue::Int64(4),
                    CellValue::Int64(5),
                    CellValue::Int64(6)
                ]),
            ])
        );
    }

    #[test]
    fn numeric_negative_and_positive_scales_decode_exact_11bit_typmod() {
        // PostgreSQL typmod for numeric(5, -2): precision = 5, 11-bit signed scale = -2 (0x7FE).
        let typmod_neg = ((5i32 << 16) | ((-2i32) & 0x7FF)) + 4;
        let (prec, scale) = numeric_precision_scale(&Type::NUMERIC, typmod_neg);
        assert_eq!(prec, Some(5));
        assert_eq!(scale.map(i64::from), Some(-2));

        // PostgreSQL typmod for numeric(12, 4).
        let typmod_pos = ((12i32 << 16) | 4) + 4;
        let (prec2, scale2) = numeric_precision_scale(&Type::NUMERIC, typmod_pos);
        assert_eq!(prec2, Some(12));
        assert_eq!(scale2.map(i64::from), Some(4));
    }

    fn build_pg_array_payload(dims: &[i32], elem_oid: i32, elem_bytes: Option<&[u8]>) -> Vec<u8> {
        let mut total = 1usize;
        for &d in dims {
            total *= d as usize;
        }
        let elem_wire_len = elem_bytes.map_or(0, <[u8]>::len);
        let mut raw = Vec::with_capacity(12 + dims.len() * 8 + total * (4 + elem_wire_len));
        raw.extend_from_slice(&(dims.len() as i32).to_be_bytes());
        raw.extend_from_slice(&i32::from(elem_bytes.is_none()).to_be_bytes());
        raw.extend_from_slice(&elem_oid.to_be_bytes());
        for &d in dims {
            raw.extend_from_slice(&d.to_be_bytes());
            raw.extend_from_slice(&1i32.to_be_bytes());
        }
        for _ in 0..total {
            match elem_bytes {
                None => raw.extend_from_slice(&(-1i32).to_be_bytes()),
                Some(b) => {
                    raw.extend_from_slice(&(b.len() as i32).to_be_bytes());
                    raw.extend_from_slice(b);
                }
            }
        }
        raw
    }

    #[test]
    fn streaming_pg_array_matches_multidim_json_and_stops_at_budget_without_tree() {
        // 2x3 matrix -> [["1","2","3"],["4","5","6"]]
        let mut mat = Vec::new();
        mat.extend_from_slice(&2i32.to_be_bytes());
        mat.extend_from_slice(&0i32.to_be_bytes());
        mat.extend_from_slice(&23i32.to_be_bytes());
        mat.extend_from_slice(&2i32.to_be_bytes());
        mat.extend_from_slice(&1i32.to_be_bytes());
        mat.extend_from_slice(&3i32.to_be_bytes());
        mat.extend_from_slice(&1i32.to_be_bytes());
        for v in 1..=6i32 {
            mat.extend_from_slice(&4i32.to_be_bytes());
            mat.extend_from_slice(&v.to_be_bytes());
        }
        let mut out = Vec::new();
        {
            let mut w = JsonRowWriter::begin(&mut out, 1024).unwrap();
            w.begin_cell().unwrap();
            write_pg_array_to_json(&Type::INT4, &mat, &mut w).unwrap();
            w.finish().unwrap();
        }
        assert_eq!(out, b"[[[\"1\",\"2\",\"3\"],[\"4\",\"5\",\"6\"]]]\n");

        // All hostile array shapes stop cleanly at the 10 MiB row budget with zero tree allocation.
        struct ArrayCase<'a> {
            name: &'a str,
            dims: &'a [i32],
            ty: Type,
            oid: i32,
            payload: Option<&'a [u8]>,
        }
        let one_i32 = 1i32.to_be_bytes();
        let date_2026 = (9527i32).to_be_bytes(); // 2026-01-31 in PG days
        let cases = [
            ArrayCase {
                name: "3m_6d",
                dims: &[3_000_000, 1, 1, 1, 1, 1],
                ty: Type::INT4,
                oid: 23,
                payload: Some(&one_i32),
            },
            ArrayCase {
                name: "2m_2d",
                dims: &[2_000_000, 1],
                ty: Type::INT4,
                oid: 23,
                payload: Some(&one_i32),
            },
            ArrayCase {
                name: "2_7m_dates",
                dims: &[2_700_000],
                ty: Type::DATE,
                oid: 1082,
                payload: Some(&date_2026),
            },
            ArrayCase {
                name: "4m_empty_texts",
                dims: &[4_000_000],
                ty: Type::TEXT,
                oid: 25,
                payload: Some(b""),
            },
            ArrayCase {
                name: "8m_nulls",
                dims: &[8_000_000],
                ty: Type::INT4,
                oid: 23,
                payload: None,
            },
        ];
        let budget = 10 * 1024 * 1024;
        for case in &cases {
            let raw = build_pg_array_payload(case.dims, case.oid, case.payload);
            let mut buf = Vec::new();
            let res = {
                let mut w = JsonRowWriter::begin(&mut buf, budget).unwrap();
                w.begin_cell().unwrap();
                write_pg_array_to_json(&case.ty, &raw, &mut w)
            };
            assert!(
                matches!(res, Err(PgWriteError::Budget)),
                "{}: expected budget overflow, got {}",
                case.name,
                res.is_ok()
            );
            assert!(
                buf.capacity() <= budget * 2,
                "{}: buffer grew to {} bytes",
                case.name,
                buf.capacity()
            );
        }
    }
}
