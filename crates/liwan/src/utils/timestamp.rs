use jiff::Timestamp;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use std::borrow::Cow;

pub(crate) struct TimestampSchema;

impl JsonSchema for TimestampSchema {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "DateTime".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": "string", "format": "date-time" })
    }
}

#[derive(Clone, Copy)]
pub(crate) struct SqlTimestamp(pub Timestamp);

impl duckdb::ToSql for SqlTimestamp {
    fn to_sql(&self) -> duckdb::Result<duckdb::types::ToSqlOutput<'_>> {
        use duckdb::types::{TimeUnit, ToSqlOutput, Value};
        let micros = self.0.as_nanosecond().div_euclid(1_000) as i64;
        Ok(ToSqlOutput::Owned(Value::Timestamp(TimeUnit::Microsecond, micros)))
    }
}

impl duckdb::types::FromSql for SqlTimestamp {
    fn column_result(value: duckdb::types::ValueRef<'_>) -> duckdb::types::FromSqlResult<Self> {
        use duckdb::types::{FromSqlError, TimeUnit, ValueRef};
        let timestamp = match value {
            ValueRef::Timestamp(TimeUnit::Second, x) => Timestamp::from_second(x),
            ValueRef::Timestamp(TimeUnit::Millisecond, x) => Timestamp::from_millisecond(x),
            ValueRef::Timestamp(TimeUnit::Microsecond, x) => Timestamp::from_microsecond(x),
            ValueRef::Timestamp(TimeUnit::Nanosecond, x) => Timestamp::from_nanosecond(i128::from(x)),
            _ => return Err(FromSqlError::InvalidType),
        };
        timestamp.map(Self).map_err(|err| FromSqlError::Other(Box::new(err)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duckdb_preserves_microsecond_precision_before_epoch() {
        let conn = duckdb::Connection::open_in_memory().unwrap();
        let timestamp = SqlTimestamp("1969-12-31T23:59:59.9999989Z".parse().unwrap());
        let decoded: SqlTimestamp = conn.query_row("select ?::timestamp", [timestamp], |row| row.get(0)).unwrap();
        assert_eq!(decoded.0, "1969-12-31T23:59:59.999998Z".parse().unwrap());
    }
}
