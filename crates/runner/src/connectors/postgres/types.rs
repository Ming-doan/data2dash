//! Binary wire-format decoding/encoding for PostgreSQL types with zero precision loss.

use std::{
    error::Error as StdError,
    fmt::Write as _,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

use bytes::BytesMut;
use data2dash_protocol::sources::CanonicalType;
use serde_json::Value;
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
use crate::connectors::{CellValue, ConnectorError, QueryParam};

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

/// Returns `true` when we have an exact binary decoder for `ty`; otherwise the caller casts the
/// column to `::text` on the PostgreSQL side so unknown/extension/composite types arrive as text.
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
                    | Type::INTERVAL
                    | Type::BIT
                    | Type::VARBIT
                    | Type::MONEY
            ) || matches!(ty.name(), "citext" | "macaddr8")
        }
    }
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

fn decode_value(ty: &Type, raw: &[u8]) -> Result<CellValue, Box<dyn StdError + Sync + Send>> {
    match ty.kind() {
        Kind::Domain(base) => return decode_value(base, raw),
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
        Type::FLOAT4 => Ok(CellValue::Float64(f64::from(f32::from_sql(ty, raw)?))),
        Type::FLOAT8 => Ok(CellValue::Float64(f64::from_sql(ty, raw)?)),
        Type::NUMERIC => Ok(CellValue::Decimal(decode_numeric(raw)?)),
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::XML | Type::UNKNOWN => {
            Ok(CellValue::Text(String::from_sql(ty, raw)?))
        }
        Type::DATE => Ok(CellValue::Date(decode_date(ty, raw)?)),
        Type::TIME => Ok(CellValue::Time(decode_time(ty, raw)?)),
        Type::TIMETZ => Ok(CellValue::Time(decode_timetz(raw)?)),
        Type::TIMESTAMP => Ok(CellValue::Timestamp(decode_timestamp(ty, raw)?)),
        Type::TIMESTAMPTZ => Ok(CellValue::TimestampTz(decode_timestamptz(ty, raw)?)),
        Type::UUID => Ok(CellValue::Uuid(Uuid::from_sql(ty, raw)?)),
        Type::JSON | Type::JSONB => Ok(CellValue::Json(Value::from_sql(ty, raw)?)),
        Type::BYTEA => Ok(CellValue::Bytes(Vec::<u8>::from_sql(ty, raw)?)),
        Type::INET | Type::CIDR => Ok(CellValue::Text(decode_inet(raw, *ty == Type::CIDR)?)),
        Type::MACADDR => Ok(CellValue::Text(decode_mac(raw, 6)?)),
        Type::INTERVAL => Ok(CellValue::Text(decode_interval(raw)?)),
        Type::BIT | Type::VARBIT => Ok(CellValue::Text(decode_bit(raw)?)),
        Type::MONEY => Ok(CellValue::Text(decode_money(raw)?)),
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

fn decode_date(ty: &Type, raw: &[u8]) -> Result<String, Box<dyn StdError + Sync + Send>> {
    if raw.len() == 4 {
        let days = i32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
        if days == i32::MAX {
            return Ok("infinity".to_owned());
        }
        if days == i32::MIN {
            return Ok("-infinity".to_owned());
        }
    }
    let date = Date::from_sql(ty, raw)?;
    Ok(format!(
        "{:04}-{:02}-{:02}",
        date.year(),
        u8::from(date.month()),
        date.day()
    ))
}

fn decode_time(ty: &Type, raw: &[u8]) -> Result<String, Box<dyn StdError + Sync + Send>> {
    let time = Time::from_sql(ty, raw)?;
    Ok(format_time(time))
}

fn format_time(time: Time) -> String {
    let micros = time.microsecond();
    if micros == 0 {
        format!(
            "{:02}:{:02}:{:02}",
            time.hour(),
            time.minute(),
            time.second()
        )
    } else {
        let base = format!(
            "{:02}:{:02}:{:02}.{:06}",
            time.hour(),
            time.minute(),
            time.second(),
            micros
        );
        base.trim_end_matches('0').to_owned()
    }
}

fn decode_timetz(raw: &[u8]) -> Result<String, Box<dyn StdError + Sync + Send>> {
    if raw.len() != 12 {
        return Err("invalid timetz payload".into());
    }
    let usecs = i64::from_be_bytes(raw[0..8].try_into()?);
    let zone_west_secs = i32::from_be_bytes(raw[8..12].try_into()?);
    if !(0..86_400_000_000).contains(&usecs) {
        return Err("timetz microseconds out of range".into());
    }
    let total_secs = (usecs / 1_000_000) as u8_or_u32::Type;
    let _ = total_secs;
    let secs_of_day = (usecs / 1_000_000) as u32;
    let micros = (usecs % 1_000_000) as u32;
    let hour = (secs_of_day / 3600) as u8;
    let minute = ((secs_of_day % 3600) / 60) as u8;
    let second = (secs_of_day % 60) as u8;
    let time = Time::from_hms_micro(hour, minute, second, micros)?;

    // PostgreSQL stores tz offset as seconds west of UTC; ISO 8601 uses east of UTC.
    let east_secs = -zone_west_secs;
    let sign = if east_secs >= 0 { '+' } else { '-' };
    let abs = east_secs.unsigned_abs();
    let tz_h = abs / 3600;
    let tz_m = (abs % 3600) / 60;
    let tz_s = abs % 60;
    if tz_s == 0 {
        Ok(format!("{}{sign}{tz_h:02}:{tz_m:02}", format_time(time)))
    } else {
        Ok(format!(
            "{}{sign}{tz_h:02}:{tz_m:02}:{tz_s:02}",
            format_time(time)
        ))
    }
}

mod u8_or_u32 {
    pub type Type = u32;
}

fn decode_timestamp(ty: &Type, raw: &[u8]) -> Result<String, Box<dyn StdError + Sync + Send>> {
    if raw.len() == 8 {
        let usecs = i64::from_be_bytes(raw.try_into()?);
        if usecs == i64::MAX {
            return Ok("infinity".to_owned());
        }
        if usecs == i64::MIN {
            return Ok("-infinity".to_owned());
        }
    }
    let dt = PrimitiveDateTime::from_sql(ty, raw)?;
    Ok(format!(
        "{:04}-{:02}-{:02}T{}",
        dt.year(),
        u8::from(dt.month()),
        dt.day(),
        format_time(dt.time())
    ))
}

fn decode_timestamptz(ty: &Type, raw: &[u8]) -> Result<String, Box<dyn StdError + Sync + Send>> {
    if raw.len() == 8 {
        let usecs = i64::from_be_bytes(raw.try_into()?);
        if usecs == i64::MAX {
            return Ok("infinity".to_owned());
        }
        if usecs == i64::MIN {
            return Ok("-infinity".to_owned());
        }
    }
    let dt = OffsetDateTime::from_sql(ty, raw)?;
    Ok(dt.format(&Rfc3339)?)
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

fn decode_interval(raw: &[u8]) -> Result<String, Box<dyn StdError + Sync + Send>> {
    if raw.len() != 16 {
        return Err("invalid interval payload".into());
    }
    let usecs = i64::from_be_bytes(raw[0..8].try_into()?);
    let days = i32::from_be_bytes(raw[8..12].try_into()?);
    let months = i32::from_be_bytes(raw[12..16].try_into()?);
    Ok(format!("{months} mons {days} days {usecs} us"))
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

fn decode_money(raw: &[u8]) -> Result<String, Box<dyn StdError + Sync + Send>> {
    if raw.len() != 8 {
        return Err("invalid money payload".into());
    }
    let cents = i64::from_be_bytes(raw.try_into()?);
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.unsigned_abs();
    Ok(format!("{sign}{}.{:02}", abs / 100, abs % 100))
}

fn decode_array(elem_ty: &Type, raw: &[u8]) -> Result<CellValue, Box<dyn StdError + Sync + Send>> {
    if raw.len() < 12 {
        return Err("invalid array header".into());
    }
    let ndim = i32::from_be_bytes(raw[0..4].try_into()?);
    if ndim < 0 {
        return Err("invalid array dimensions".into());
    }
    let ndim = ndim as usize;
    if ndim == 0 {
        return Ok(CellValue::Json(Value::Array(Vec::new())));
    }
    let header_end = 12 + ndim * 8;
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

    let mut pos = header_end;
    let mut flat = Vec::with_capacity(total_elems);
    for _ in 0..total_elems {
        if pos + 4 > raw.len() {
            return Err("truncated array element length".into());
        }
        let len = i32::from_be_bytes(raw[pos..pos + 4].try_into()?);
        pos += 4;
        if len < 0 {
            flat.push(Value::Null);
            continue;
        }
        let len = len as usize;
        if pos + len > raw.len() {
            return Err("truncated array element data".into());
        }
        let cell = decode_value(elem_ty, &raw[pos..pos + len])?;
        pos += len;
        flat.push(cell.to_wire_json());
    }

    let mut iter = flat.into_iter();
    let nested = reshape_array(&dims, &mut iter);
    Ok(CellValue::Json(nested))
}

fn reshape_array(dims: &[usize], iter: &mut impl Iterator<Item = Value>) -> Value {
    match dims {
        [] => iter.next().unwrap_or(Value::Null),
        [len] => Value::Array((0..*len).filter_map(|_| iter.next()).collect()),
        [len, rest @ ..] => Value::Array((0..*len).map(|_| reshape_array(rest, iter)).collect()),
    }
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
                Type::JSON | Type::JSONB => {
                    let v: Value = serde_json::from_str(s)?;
                    v.to_sql(ty, out)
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

    // Trim leading zero groups when integer part is empty, and trailing zero groups.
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

#[must_use]
pub fn estimate_cell_bytes(cell: &CellValue) -> usize {
    match cell {
        CellValue::Null => 4,
        CellValue::Boolean(_) => 5,
        CellValue::Int64(_) | CellValue::Uint64(_) => 22,
        CellValue::Float64(_) => 24,
        CellValue::Decimal(s)
        | CellValue::Text(s)
        | CellValue::Date(s)
        | CellValue::Time(s)
        | CellValue::Timestamp(s)
        | CellValue::TimestampTz(s) => s.len() + 2,
        CellValue::Uuid(_) => 38,
        CellValue::Json(v) => serde_json::to_string(v).map(|s| s.len()).unwrap_or(16),
        CellValue::Bytes(b) => b.len().div_ceil(3) * 4 + 2,
    }
}
