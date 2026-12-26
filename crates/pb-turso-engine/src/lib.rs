//! Synchronous SQLite-shaped facade over the in-process Turso engine.
//!
//! The rest of the workspace talks to SQLite through a small part of the
//! `rusqlite` API.  Keeping that surface here lets the engine underneath be
//! replaced without touching queries, models or handlers.  Turso's synchronous
//! rsapi runs directly on the caller's thread with `async_io` disabled, so no
//! runtime, task or actor hop is needed.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::marker::PhantomData;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Duration;

use turso::core::{IOResult, OpenFlags};
use turso_sdk_kit::rsapi::{
    TursoConnection, TursoDatabase, TursoDatabaseConfig, TursoError, TursoStatement,
    TursoStatusCode,
};
use turso_sdk_kit::IoBackend;

const SQLITE_ERROR: i32 = 1;
const SQLITE_BUSY: i32 = 5;
const SQLITE_READONLY: i32 = 8;
const SQLITE_IOERR: i32 = 10;
const SQLITE_CORRUPT: i32 = 11;
const SQLITE_FULL: i32 = 13;
const SQLITE_CONSTRAINT: i32 = 19;
const SQLITE_MISMATCH: i32 = 20;
const SQLITE_MISUSE: i32 = 21;
const SQLITE_NOTADB: i32 = 26;

pub mod types {
    use super::Result;

    /// SQLite storage class.  Turso's own value type has the same shape, so
    /// parameters and rows keep the same storage classes without a lossy
    /// intermediate representation.
    pub use turso::Value;

    #[derive(Clone, Copy, Debug)]
    pub enum Type {
        Null,
        Integer,
        Real,
        Text,
        Blob,
    }

    #[derive(Clone, Copy, Debug)]
    pub enum ValueRef<'a> {
        Null,
        Integer(i64),
        Real(f64),
        Text(&'a [u8]),
        Blob(&'a [u8]),
    }

    pub trait ValueExt {
        fn as_i64(&self) -> Result<i64>;
        fn as_str(&self) -> Result<&str>;
    }

    impl ValueExt for Value {
        fn as_i64(&self) -> Result<i64> {
            match self {
                Value::Integer(v) => Ok(*v),
                Value::Null => Err(super::Error::InvalidColumnType(
                    0,
                    "value".to_string(),
                    Type::Null,
                )),
                other => match other {
                    Value::Real(v) => Ok(*v as i64),
                    Value::Text(v) => v.parse().map_err(|_| {
                        super::Error::InvalidColumnType(0, "value".to_string(), Type::Text)
                    }),
                    Value::Blob(_) => Err(super::Error::InvalidColumnType(
                        0,
                        "value".to_string(),
                        Type::Blob,
                    )),
                    Value::Integer(v) => Ok(*v),
                    Value::Null => unreachable!(),
                },
            }
        }

        fn as_str(&self) -> Result<&str> {
            match self {
                Value::Text(v) => Ok(v),
                other => Err(super::Error::InvalidColumnType(
                    0,
                    "value".to_string(),
                    value_type(other),
                )),
            }
        }
    }

    pub(super) fn value_type(value: &Value) -> Type {
        match value {
            Value::Null => Type::Null,
            Value::Integer(_) => Type::Integer,
            Value::Real(_) => Type::Real,
            Value::Text(_) => Type::Text,
            Value::Blob(_) => Type::Blob,
        }
    }

    impl<'a> ValueRef<'a> {
        pub fn as_str(self) -> Result<&'a str> {
            match self {
                ValueRef::Text(bytes) => std::str::from_utf8(bytes)
                    .map_err(|e| super::Error::Utf8Error(e)),
                other => Err(super::Error::InvalidColumnType(
                    0,
                    "value".to_string(),
                    other.data_type(),
                )),
            }
        }

        pub fn data_type(self) -> Type {
            match self {
                ValueRef::Null => Type::Null,
                ValueRef::Integer(_) => Type::Integer,
                ValueRef::Real(_) => Type::Real,
                ValueRef::Text(_) => Type::Text,
                ValueRef::Blob(_) => Type::Blob,
            }
        }
    }
}

pub mod ffi {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Error {
        pub code: i32,
        pub extended_code: i32,
    }
}

#[derive(Debug)]
pub enum Error {
    QueryReturnedNoRows,
    SqliteFailure(ffi::Error, Option<String>),
    SqlInputError {
        error: ffi::Error,
        msg: String,
        sql: String,
        offset: usize,
    },
    InvalidColumnIndex(usize),
    InvalidColumnName(String),
    InvalidColumnType(usize, String, types::Type),
    InvalidParameterCount(usize, usize),
    InvalidParameterName(String),
    Utf8Error(std::str::Utf8Error),
    FromSqlConversionFailure(usize, types::Type, Box<dyn std::error::Error + Send + Sync>),
    ToSqlConversionFailure(Box<dyn std::error::Error + Send + Sync>),
    ExecuteReturnedResults,
    StatementChangedRows(usize),
    MultipleStatement,
    ExecuteBatchDisallowed,
    InvalidQuery,
    InvalidPath,
    Misuse(&'static str),
    Unsupported(&'static str),
    Other(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::QueryReturnedNoRows => write!(f, "Query returned no rows"),
            Error::SqliteFailure(err, msg) => {
                if let Some(msg) = msg {
                    write!(f, "{msg}")
                } else {
                    write!(f, "SQLite error code {}", err.extended_code)
                }
            }
            Error::SqlInputError { msg, .. } => write!(f, "{msg}"),
            Error::InvalidColumnIndex(idx) => write!(f, "Invalid column index: {idx}"),
            Error::InvalidColumnName(name) => write!(f, "Invalid column name: {name}"),
            Error::InvalidColumnType(idx, name, ty) => {
                write!(f, "Invalid column type {ty:?} at index {idx}: {name}")
            }
            Error::InvalidParameterCount(expected, got) => {
                write!(f, "Invalid parameter count: expected {expected}, got {got}")
            }
            Error::InvalidParameterName(name) => write!(f, "Invalid parameter name: {name}"),
            Error::Utf8Error(err) => err.fmt(f),
            Error::FromSqlConversionFailure(idx, ty, err) => {
                write!(f, "Conversion error from SQL type {ty:?} at index {idx}: {err}")
            }
            Error::ToSqlConversionFailure(err) => err.fmt(f),
            Error::ExecuteReturnedResults => write!(f, "Execute returned results"),
            Error::StatementChangedRows(n) => write!(f, "Statement changed {n} rows"),
            Error::MultipleStatement => write!(f, "Multiple statements provided"),
            Error::ExecuteBatchDisallowed => write!(f, "Execute batch is disallowed"),
            Error::InvalidQuery => write!(f, "Query is not read-only"),
            Error::InvalidPath => write!(f, "Invalid path"),
            Error::Misuse(msg) => write!(f, "{msg}"),
            Error::Unsupported(msg) => write!(f, "unsupported SQLite feature: {msg}"),
            Error::Other(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for Error {}

impl Error {
    fn ffi(code: i32, extended_code: i32) -> ffi::Error {
        ffi::Error {
            code,
            extended_code,
        }
    }

    fn from_turso(err: TursoError, sql: &str) -> Self {
        let (code, extended) = match &err {
            TursoError::Constraint(_) => (SQLITE_CONSTRAINT, SQLITE_CONSTRAINT),
            TursoError::Mismatch(_) => (SQLITE_MISMATCH, SQLITE_MISMATCH),
            TursoError::Readonly(_) => (SQLITE_READONLY, SQLITE_READONLY),
            TursoError::Busy(_) | TursoError::BusySnapshot(_) => (SQLITE_BUSY, SQLITE_BUSY),
            TursoError::DatabaseFull(_) => (SQLITE_FULL, SQLITE_FULL),
            TursoError::Corrupt(_) => (SQLITE_CORRUPT, SQLITE_CORRUPT),
            TursoError::NotAdb(_) => (SQLITE_NOTADB, SQLITE_NOTADB),
            TursoError::IoError(_, _) => (SQLITE_IOERR, SQLITE_IOERR),
            TursoError::Misuse(_) => (SQLITE_MISUSE, SQLITE_MISUSE),
            _ => (SQLITE_ERROR, SQLITE_ERROR),
        };
        let message = normalize_turso_error_message(err.to_string());
        if !sql.is_empty() && message.to_ascii_lowercase().contains("syntax") {
            Error::SqlInputError {
                error: Error::ffi(code, extended),
                msg: message,
                sql: sql.to_string(),
                offset: 0,
            }
        } else {
            Error::SqliteFailure(Error::ffi(code, extended), Some(message))
        }
    }
}

/// Rewrite the handful of Turso diagnostic strings that differ from SQLite's
/// wording so callers (and the Go-compatible error formatter) observe the
/// same messages as the reference engine.
fn normalize_turso_error_message(message: String) -> String {
    if let Some(rest) = message.strip_prefix("cannot drop column \"") {
        if let Some((_column, after)) = rest.split_once("\": referenced in VIEW ") {
            if let Some((view, detail)) = after.split_once(": ") {
                if let Some((_, inner)) = detail.rsplit_once(". ") {
                    return format!("error in view {view} after drop column: {inner}");
                }
            }
        }
    }
    message
}

pub type Result<T> = std::result::Result<T, Error>;

pub trait ToSql {
    fn to_sql(&self) -> Result<types::Value>;

    /// Owned conversion used when a parameter collection is consumed, so an
    /// owned `types::Value` can move instead of cloning its text/blob.
    fn into_sql(self) -> Result<types::Value>
    where
        Self: Sized,
    {
        self.to_sql()
    }
}

impl<T: ToSql + ?Sized> ToSql for &T {
    fn to_sql(&self) -> Result<types::Value> {
        (*self).to_sql()
    }
}

impl ToSql for types::Value {
    fn to_sql(&self) -> Result<types::Value> {
        Ok(self.clone())
    }

    fn into_sql(self) -> Result<types::Value> {
        Ok(self)
    }
}

macro_rules! to_sql_integer {
    ($($ty:ty),* $(,)?) => {$(
        impl ToSql for $ty {
            fn to_sql(&self) -> Result<types::Value> {
                Ok(types::Value::Integer(*self as i64))
            }
        }
    )*};
}
to_sql_integer!(i8, i16, i32, i64, u8, u16, u32, isize);

impl ToSql for u64 {
    fn to_sql(&self) -> Result<types::Value> {
        i64::try_from(*self)
            .map(types::Value::Integer)
            .map_err(|e| Error::ToSqlConversionFailure(Box::new(e)))
    }
}

impl ToSql for usize {
    fn to_sql(&self) -> Result<types::Value> {
        i64::try_from(*self)
            .map(types::Value::Integer)
            .map_err(|e| Error::ToSqlConversionFailure(Box::new(e)))
    }
}

impl ToSql for bool {
    fn to_sql(&self) -> Result<types::Value> {
        Ok(types::Value::Integer(i64::from(*self)))
    }
}

impl ToSql for f64 {
    fn to_sql(&self) -> Result<types::Value> {
        Ok(types::Value::Real(*self))
    }
}

impl ToSql for f32 {
    fn to_sql(&self) -> Result<types::Value> {
        Ok(types::Value::Real(*self as f64))
    }
}

impl ToSql for str {
    fn to_sql(&self) -> Result<types::Value> {
        Ok(types::Value::Text(self.to_string()))
    }
}

impl ToSql for String {
    fn to_sql(&self) -> Result<types::Value> {
        Ok(types::Value::Text(self.clone()))
    }
}

impl ToSql for [u8] {
    fn to_sql(&self) -> Result<types::Value> {
        Ok(types::Value::Blob(self.to_vec()))
    }
}

impl ToSql for Vec<u8> {
    fn to_sql(&self) -> Result<types::Value> {
        Ok(types::Value::Blob(self.clone()))
    }
}

impl<T: ToSql> ToSql for Option<T> {
    fn to_sql(&self) -> Result<types::Value> {
        match self {
            Some(value) => value.to_sql(),
            None => Ok(types::Value::Null),
        }
    }
}

pub trait IntoParams {
    fn into_params(self) -> Result<Vec<types::Value>>;
}

impl IntoParams for () {
    fn into_params(self) -> Result<Vec<types::Value>> {
        Ok(Vec::new())
    }
}

impl IntoParams for &[&dyn ToSql] {
    fn into_params(self) -> Result<Vec<types::Value>> {
        self.iter().map(|v| v.to_sql()).collect()
    }
}

impl IntoParams for &[types::Value] {
    fn into_params(self) -> Result<Vec<types::Value>> {
        Ok(self.to_vec())
    }
}

impl<T: ToSql> IntoParams for Vec<T> {
    fn into_params(self) -> Result<Vec<types::Value>> {
        self.into_iter().map(|v| v.into_sql()).collect()
    }
}

impl<T: ToSql> IntoParams for &Vec<T> {
    fn into_params(self) -> Result<Vec<types::Value>> {
        self.iter().map(|v| v.to_sql()).collect()
    }
}

impl<T: ToSql> IntoParams for (T,) {
    fn into_params(self) -> Result<Vec<types::Value>> {
        Ok(vec![self.0.to_sql()?])
    }
}

impl<A: ToSql, B: ToSql> IntoParams for (A, B) {
    fn into_params(self) -> Result<Vec<types::Value>> {
        Ok(vec![self.0.to_sql()?, self.1.to_sql()?])
    }
}

impl<A: ToSql, B: ToSql, C: ToSql> IntoParams for (A, B, C) {
    fn into_params(self) -> Result<Vec<types::Value>> {
        Ok(vec![
            self.0.to_sql()?,
            self.1.to_sql()?,
            self.2.to_sql()?,
        ])
    }
}

impl IntoParams for [&(dyn ToSql + Send + Sync); 0] {
    fn into_params(self) -> Result<Vec<types::Value>> {
        Ok(Vec::new())
    }
}

macro_rules! array_params {
    ($($n:literal),* $(,)?) => {$(
        impl<T: ToSql> IntoParams for [T; $n] {
            fn into_params(self) -> Result<Vec<types::Value>> {
                self.into_iter().map(|v| v.into_sql()).collect()
            }
        }
        impl<T: ToSql> IntoParams for &[T; $n] {
            fn into_params(self) -> Result<Vec<types::Value>> {
                self.iter().map(|v| v.to_sql()).collect()
            }
        }
    )*};
}
array_params!(
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
    26, 27, 28, 29, 30, 31, 32
);

pub struct ParamsFromIter<I>(I);

pub fn params_from_iter<I>(iter: I) -> ParamsFromIter<I::IntoIter>
where
    I: IntoIterator,
    I::Item: ToSql,
{
    ParamsFromIter(iter.into_iter())
}

impl<I> IntoParams for ParamsFromIter<I>
where
    I: Iterator,
    I::Item: ToSql,
{
    fn into_params(self) -> Result<Vec<types::Value>> {
        self.0.map(|v| v.into_sql()).collect()
    }
}

#[macro_export]
macro_rules! params {
    () => {
        &[] as &[&dyn $crate::ToSql]
    };
    ($($param:expr),+ $(,)?) => {
        &[$(&$param as &dyn $crate::ToSql),+] as &[&dyn $crate::ToSql]
    };
}

pub use types::{Type, Value};

pub trait FromSql: Sized {
    fn column_result(value: types::ValueRef<'_>) -> Result<Self>;
}

impl<T: FromSql> FromSql for Option<T> {
    fn column_result(value: types::ValueRef<'_>) -> Result<Self> {
        if matches!(value, types::ValueRef::Null) {
            Ok(None)
        } else {
            T::column_result(value).map(Some)
        }
    }
}

impl FromSql for i64 {
    fn column_result(value: types::ValueRef<'_>) -> Result<Self> {
        match value {
            types::ValueRef::Integer(v) => Ok(v),
            other => Err(Error::InvalidColumnType(0, String::new(), other.data_type())),
        }
    }
}

impl FromSql for i32 {
    fn column_result(value: types::ValueRef<'_>) -> Result<Self> {
        i64::column_result(value).and_then(|v| {
            i32::try_from(v).map_err(|e| Error::ToSqlConversionFailure(Box::new(e)))
        })
    }
}

impl FromSql for u64 {
    fn column_result(value: types::ValueRef<'_>) -> Result<Self> {
        i64::column_result(value).and_then(|v| {
            u64::try_from(v).map_err(|e| Error::ToSqlConversionFailure(Box::new(e)))
        })
    }
}

impl FromSql for usize {
    fn column_result(value: types::ValueRef<'_>) -> Result<Self> {
        i64::column_result(value).and_then(|v| {
            usize::try_from(v).map_err(|e| Error::ToSqlConversionFailure(Box::new(e)))
        })
    }
}

impl FromSql for f64 {
    fn column_result(value: types::ValueRef<'_>) -> Result<Self> {
        match value {
            types::ValueRef::Real(v) => Ok(v),
            types::ValueRef::Integer(v) => Ok(v as f64),
            other => Err(Error::InvalidColumnType(0, String::new(), other.data_type())),
        }
    }
}

impl FromSql for bool {
    fn column_result(value: types::ValueRef<'_>) -> Result<Self> {
        match value {
            types::ValueRef::Integer(v) => Ok(v != 0),
            types::ValueRef::Real(v) => Ok(v != 0.0),
            other => Err(Error::InvalidColumnType(0, String::new(), other.data_type())),
        }
    }
}

impl FromSql for String {
    fn column_result(value: types::ValueRef<'_>) -> Result<Self> {
        match value {
            types::ValueRef::Text(bytes) => {
                String::from_utf8(bytes.to_vec()).map_err(|e| Error::Utf8Error(e.utf8_error()))
            }
            other => Err(Error::InvalidColumnType(0, String::new(), other.data_type())),
        }
    }
}

impl FromSql for Vec<u8> {
    fn column_result(value: types::ValueRef<'_>) -> Result<Self> {
        match value {
            types::ValueRef::Blob(bytes) => Ok(bytes.to_vec()),
            types::ValueRef::Text(bytes) => Ok(bytes.to_vec()),
            other => Err(Error::InvalidColumnType(0, String::new(), other.data_type())),
        }
    }
}

impl FromSql for types::Value {
    fn column_result(value: types::ValueRef<'_>) -> Result<Self> {
        Ok(match value {
            types::ValueRef::Null => types::Value::Null,
            types::ValueRef::Integer(v) => types::Value::Integer(v),
            types::ValueRef::Real(v) => types::Value::Real(v),
            types::ValueRef::Text(v) => types::Value::Text(String::from_utf8_lossy(v).into_owned()),
            types::ValueRef::Blob(v) => types::Value::Blob(v.to_vec()),
        })
    }
}

pub trait RowIndex {
    fn index(&self, columns: &[String]) -> Option<usize>;
}

impl RowIndex for usize {
    fn index(&self, _columns: &[String]) -> Option<usize> {
        Some(*self)
    }
}

impl RowIndex for str {
    fn index(&self, columns: &[String]) -> Option<usize> {
        columns.iter().position(|name| name == self)
    }
}

impl RowIndex for String {
    fn index(&self, columns: &[String]) -> Option<usize> {
        columns.iter().position(|name| name == self)
    }
}

impl<T: RowIndex + ?Sized> RowIndex for &T {
    fn index(&self, columns: &[String]) -> Option<usize> {
        (*self).index(columns)
    }
}

pub struct Row<'a> {
    columns: Arc<Vec<String>>,
    values: Vec<types::Value>,
    _marker: PhantomData<&'a ()>,
}

impl<'a> Row<'a> {
    pub fn get<I: RowIndex, T: FromSql>(&self, idx: I) -> Result<T> {
        let idx = idx
            .index(self.columns.as_slice())
            .ok_or_else(|| Error::InvalidColumnName("column".to_string()))?;
        let value = self
            .values
            .get(idx)
            .ok_or(Error::InvalidColumnIndex(idx))?;
        T::column_result(value_ref(value))
    }

    pub fn get_ref(&self, idx: usize) -> Result<types::ValueRef<'_>> {
        let value = self
            .values
            .get(idx)
            .ok_or(Error::InvalidColumnIndex(idx))?;
        Ok(value_ref(value))
    }

    pub fn as_ref(&self) -> &Row<'a> {
        self
    }

    pub fn column_names(&self) -> &Vec<String> {
        self.columns.as_ref()
    }

    pub fn column_count(&self) -> usize {
        self.values.len()
    }

    pub fn columns(&self) -> &[String] {
        self.columns.as_slice()
    }
}

fn value_ref(value: &types::Value) -> types::ValueRef<'_> {
    match value {
        types::Value::Null => types::ValueRef::Null,
        types::Value::Integer(v) => types::ValueRef::Integer(*v),
        types::Value::Real(v) => types::ValueRef::Real(*v),
        types::Value::Text(v) => types::ValueRef::Text(v.as_bytes()),
        types::Value::Blob(v) => types::ValueRef::Blob(v),
    }
}

pub struct Rows {
    rows: std::vec::IntoIter<Row<'static>>,
    current: Option<Row<'static>>,
    column_count: usize,
}

impl Rows {
    pub fn next(&mut self) -> Result<Option<&Row<'static>>> {
        self.current = self.rows.next();
        Ok(self.current.as_ref())
    }

    pub fn column_count(&self) -> usize {
        self.column_count
    }
}

pub struct MappedRows<'a, F> {
    rows: std::vec::IntoIter<Row<'a>>,
    f: F,
}

impl<T, F> Iterator for MappedRows<'_, F>
where
    F: FnMut(&Row<'_>) -> Result<T>,
{
    type Item = Result<T>;

    fn next(&mut self) -> Option<Self::Item> {
        self.rows.next().map(|row| (self.f)(&row))
    }
}

pub trait OptionalExtension<T> {
    fn optional(self) -> Result<Option<T>>;
}

impl<T> OptionalExtension<T> for Result<T> {
    fn optional(self) -> Result<Option<T>> {
        match self {
            Ok(value) => Ok(Some(value)),
            Err(Error::QueryReturnedNoRows) => Ok(None),
            Err(err) => Err(err),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Column {
    name: String,
    decl_type: Option<String>,
}

impl Column {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn decl_type(&self) -> Option<&str> {
        self.decl_type.as_deref()
    }
}

/// Serializes writers on one database file before they reach Turso.
///
/// Turso can return `Busy` immediately instead of honoring SQLite's busy
/// timeout while another connection is writing.  Serializing writers
/// in-process keeps a second writer from ever observing `Busy`, so synchronous
/// calls never spin or fail spuriously.
struct WriteGate {
    state: Mutex<GateState>,
}

struct GateState {
    next_ticket: u64,
    serving: u64,
    held: bool,
    waiters: VecDeque<(u64, std::thread::Thread)>,
}

impl WriteGate {
    fn new() -> Self {
        Self {
            state: Mutex::new(GateState {
                next_ticket: 0,
                serving: 0,
                held: false,
                waiters: VecDeque::new(),
            }),
        }
    }

    fn acquire(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let ticket = state.next_ticket;
        state.next_ticket += 1;
        if ticket == state.serving && !state.held {
            state.held = true;
            return;
        }
        state.waiters.push_back((ticket, std::thread::current()));
        drop(state);
        loop {
            std::thread::park();
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if ticket == state.serving && !state.held {
                state.held = true;
                return;
            }
        }
    }

    fn release(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.held = false;
        state.serving += 1;
        if let Some((_, waiter)) = state.waiters.pop_front() {
            waiter.unpark();
        }
    }
}

fn is_sql_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_sql_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn skip_sql_space(bytes: &[u8], mut i: usize) -> usize {
    loop {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i + 1 < bytes.len() && bytes[i] == b'-' && bytes[i + 1] == b'-' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        break;
    }
    i
}

fn skip_sql_quoted(bytes: &[u8], mut i: usize) -> usize {
    let quote = bytes[i];
    let close = if quote == b'[' { b']' } else { quote };
    i += 1;
    while i < bytes.len() {
        if bytes[i] == close {
            if close != b']' && i + 1 < bytes.len() && bytes[i + 1] == close {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    i
}

fn read_sql_paren(bytes: &[u8], open: usize) -> (String, usize) {
    let mut depth = 0usize;
    let start = open + 1;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' | b'"' | b'`' | b'[' => {
                i = skip_sql_quoted(bytes, i);
                continue;
            }
            b'-' if i + 1 < bytes.len() && bytes[i + 1] == b'-' => {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
                continue;
            }
            b'(' => depth += 1,
            b')' => {
                if depth == 0 {
                    return (
                        String::from_utf8_lossy(&bytes[start..i]).into_owned(),
                        i + 1,
                    );
                }
                depth -= 1;
            }
            _ => {}
        }
        i += 1;
    }
    (
        String::from_utf8_lossy(&bytes[start..]).into_owned(),
        bytes.len(),
    )
}

fn read_pragma_arg(sql: &str, bytes: &[u8], i: usize) -> Option<(String, usize)> {
    let j = skip_sql_space(bytes, i);
    if j < bytes.len() && bytes[j] == b'(' {
        let (arg, next) = read_sql_paren(bytes, j);
        return Some((arg, next));
    }
    if j < bytes.len() && bytes[j] == b'=' {
        let start = skip_sql_space(bytes, j + 1);
        if start >= bytes.len() {
            return Some((String::new(), start));
        }
        let end = if matches!(bytes[start], b'\'' | b'"' | b'`' | b'[') {
            skip_sql_quoted(bytes, start)
        } else {
            let mut end = start;
            while end < bytes.len()
                && !bytes[end].is_ascii_whitespace()
                && bytes[end] != b';'
            {
                end += 1;
            }
            end
        };
        return Some((sql[start..end].to_string(), end));
    }
    None
}

/// Collect the raw argument of every `PRAGMA table_info(...)` / `pragma_table_info(...)`
/// / `PRAGMA schema.table_info(...)` reference in the statement.
fn find_table_info_args(sql: &str) -> Vec<String> {
    let bytes = sql.as_bytes();
    let lower: Vec<u8> = bytes.iter().map(|b| b.to_ascii_lowercase()).collect();
    let mut args = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if matches!(b, b'\'' | b'"' | b'`' | b'[') {
            i = skip_sql_quoted(bytes, i);
            continue;
        }
        if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if is_sql_ident_start(b) {
            let start = i;
            while i < bytes.len() && is_sql_ident_byte(bytes[i]) {
                i += 1;
            }
            let word = &lower[start..i];
            if word == b"pragma_table_info" {
                if let Some((arg, next)) = read_pragma_arg(sql, bytes, i) {
                    args.push(arg);
                    i = next;
                }
                continue;
            }
            if word == b"pragma" {
                let j = skip_sql_space(bytes, i);
                let ident_start = j;
                let mut j_end = j;
                while j_end < bytes.len() && is_sql_ident_byte(bytes[j_end]) {
                    j_end += 1;
                }
                let ident = &lower[ident_start..j_end];
                if ident == b"table_info" {
                    if let Some((arg, next)) = read_pragma_arg(sql, bytes, j_end) {
                        args.push(arg);
                        i = next;
                    }
                    continue;
                }
                let dot = skip_sql_space(bytes, j_end);
                if dot < bytes.len() && bytes[dot] == b'.' {
                    let mut k = skip_sql_space(bytes, dot + 1);
                    let k_start = k;
                    while k < bytes.len() && is_sql_ident_byte(bytes[k]) {
                        k += 1;
                    }
                    if &lower[k_start..k] == b"table_info" {
                        if let Some((arg, next)) = read_pragma_arg(sql, bytes, k) {
                            args.push(arg);
                            i = next;
                        }
                        continue;
                    }
                }
                continue;
            }
            continue;
        }
        i += 1;
    }
    args
}

fn parse_table_info_name(arg: &str, params: &[types::Value]) -> Option<String> {
    let arg = arg.trim();
    if arg.is_empty() {
        return None;
    }
    if let Some(rest) = arg.strip_prefix('?') {
        if rest.is_empty() {
            return match params.first()? {
                types::Value::Text(name) => Some(name.clone()),
                _ => None,
            };
        }
        if rest.chars().all(|ch| ch.is_ascii_digit()) {
            let index = rest.parse::<usize>().ok()?.checked_sub(1)?;
            return match params.get(index)? {
                types::Value::Text(name) => Some(name.clone()),
                _ => None,
            };
        }
        return match params.first()? {
            types::Value::Text(name) => Some(name.clone()),
            _ => None,
        };
    }
    if matches!(arg.as_bytes().first(), Some(b':' | b'@' | b'$')) {
        return match params.first()? {
            types::Value::Text(name) => Some(name.clone()),
            _ => None,
        };
    }
    let chars: Vec<char> = arg.chars().collect();
    let first = *chars.first()?;
    if matches!(first, '\'' | '"' | '`' | '[') {
        let close = if first == '[' { ']' } else { first };
        if chars.last() != Some(&close) {
            return None;
        }
        let inner: String = chars[1..chars.len() - 1].iter().collect();
        let doubled = format!("{close}{close}");
        return Some(inner.replace(&doubled, &close.to_string()));
    }
    if arg
        .chars()
        .all(|ch| ch.is_alphanumeric() || ch == '_' || ch == '$' || ch == '.')
    {
        return Some(arg.to_string());
    }
    None
}

fn schema_object_is_view(conn: &TursoConnection, name: &str) -> Result<bool> {
    let mut stmt = conn
        .prepare_single("SELECT type FROM sqlite_master WHERE name = ?1")
        .map_err(|e| Error::from_turso(e, ""))?;
    let rows = query_values(
        &mut stmt,
        "",
        vec![types::Value::Text(name.to_string())],
        1,
    )?;
    for values in rows {
        if let Some(types::Value::Text(kind)) = values.into_iter().next() {
            if kind.eq_ignore_ascii_case("view") {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn validate_view_select(conn: &TursoConnection, name: &str) -> Result<()> {
    let quoted = name.replace('"', "\"\"");
    let sql = format!("SELECT * FROM \"{quoted}\" LIMIT 0");
    let result = (|| -> Result<()> {
        let mut stmt = conn
            .prepare_single(&sql)
            .map_err(|e| Error::from_turso(e, &sql))?;
        query_values(&mut stmt, &sql, Vec::new(), 0)?;
        Ok(())
    })();
    match result {
        Ok(()) => Ok(()),
        Err(err) => {
            let message = match &err {
                Error::SqliteFailure(_, Some(message)) => message.clone(),
                Error::SqlInputError { msg, .. } => msg.clone(),
                other => other.to_string(),
            };
            let message = if let Some(rest) = message.strip_prefix("no such table: ") {
                if rest.contains('.') {
                    message
                } else {
                    format!("no such table: main.{rest}")
                }
            } else {
                message
            };
            Err(Error::SqliteFailure(
                Error::ffi(SQLITE_ERROR, SQLITE_ERROR),
                Some(message),
            ))
        }
    }
}

/// SQLite compiles a view's SELECT when `PRAGMA table_info` inspects it,
/// reporting missing tables/columns.  Turso returns the stored column list
/// without preparing the view, so validate views before handing the pragma to
/// Turso.
fn validate_table_info_views(
    conn: &TursoConnection,
    sql: &str,
    params: &[types::Value],
) -> Result<()> {
    for arg in find_table_info_args(sql) {
        let Some(name) = parse_table_info_name(&arg, params) else {
            continue;
        };
        if schema_object_is_view(conn, &name)? {
            validate_view_select(conn, &name)?;
        }
    }
    Ok(())
}

fn strip_outer_parens(expr: &str) -> Option<&str> {
    let bytes = expr.as_bytes();
    if bytes.first() != Some(&b'(') || bytes.last() != Some(&b')') {
        return None;
    }
    let mut depth = 0i32;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' | b'"' | b'`' | b'[' => {
                i = skip_sql_quoted(bytes, i);
                continue;
            }
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    if i + 1 == bytes.len() {
                        return Some(&expr[1..bytes.len() - 1]);
                    }
                    return None;
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn keep_default_space(out: &str, next: char) -> bool {
    let Some(prev) = out.chars().last() else {
        return false;
    };
    if prev == '(' || prev == '[' {
        return false;
    }
    if matches!(next, ')' | ',' | ']') {
        return false;
    }
    if next == '(' {
        return !(prev.is_alphanumeric()
            || matches!(prev, '_' | '$' | '"' | '\'' | '`'));
    }
    if prev == ',' {
        return false;
    }
    true
}

/// Re-render Turso's spaced default-expression text in the compact style of
/// the original CREATE TABLE SQL returned by SQLite's `table_info` pragma.
fn normalize_default_sql(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let expr = strip_outer_parens(trimmed)
        .map(str::trim)
        .unwrap_or(trimmed);
    let chars: Vec<char> = expr.chars().collect();
    let mut out = String::with_capacity(expr.len());
    let mut i = 0usize;
    let mut pending_space = false;
    while i < chars.len() {
        let ch = chars[i];
        if matches!(ch, '\'' | '"' | '`' | '[') {
            if pending_space && keep_default_space(&out, ch) {
                out.push(' ');
            }
            pending_space = false;
            let close = if ch == '[' { ']' } else { ch };
            out.push(ch);
            i += 1;
            while i < chars.len() {
                let c = chars[i];
                out.push(c);
                i += 1;
                if c == close {
                    if close != ']' && i < chars.len() && chars[i] == close {
                        out.push(chars[i]);
                        i += 1;
                        continue;
                    }
                    break;
                }
            }
            continue;
        }
        if ch.is_whitespace() {
            pending_space = true;
            i += 1;
            continue;
        }
        if ch == '|' && i + 1 < chars.len() && chars[i + 1] == '|' {
            while out.ends_with(' ') {
                out.pop();
            }
            out.push_str("||");
            i += 2;
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            pending_space = false;
            continue;
        }
        if pending_space {
            if keep_default_space(&out, ch) {
                out.push(' ');
            }
            pending_space = false;
        }
        out.push(ch);
        i += 1;
    }
    out.trim().to_string()
}

fn normalize_default_columns(names: &[String], values: &mut [types::Value]) {
    if let Some(index) = names
        .iter()
        .position(|name| name.eq_ignore_ascii_case("dflt_value"))
    {
        if let Some(types::Value::Text(text)) = values.get_mut(index) {
            *text = normalize_default_sql(text);
        }
    }
}

struct CachedInfo {
    sql: Arc<str>,
    columns: Arc<Vec<Column>>,
    names: Arc<Vec<String>>,
    readonly: bool,
    schema_change: bool,
    table_info: bool,
}

impl CachedInfo {
    fn from_stmt(stmt: &TursoStatement, sql: &str) -> Self {
        let columns = columns_of(stmt);
        let names = Arc::new(columns.iter().map(|column| column.name.clone()).collect());
        Self {
            sql: Arc::from(sql),
            columns: Arc::new(columns),
            names,
            readonly: sql_is_readonly(sql),
            schema_change: is_schema_change(sql),
            table_info: !find_table_info_args(sql).is_empty(),
        }
    }
}

type StmtHandle = Arc<Mutex<Box<TursoStatement>>>;

struct CachedStatement {
    stmt: StmtHandle,
    info: Arc<CachedInfo>,
}

impl CachedStatement {
    fn new(stmt: Box<TursoStatement>, sql: &str) -> Arc<Self> {
        let info = Arc::new(CachedInfo::from_stmt(&stmt, sql));
        let stmt: StmtHandle = Arc::new(Mutex::new(stmt));
        Arc::new(Self { stmt, info })
    }
}

struct Inner {
    statements: HashMap<String, Arc<CachedStatement>>,
    schema_generation: u64,
    conn: Arc<TursoConnection>,
    _db: Arc<TursoDatabase>,
    last_insert_rowid: i64,
    changes: usize,
    gate: Option<Arc<WriteGate>>,
    gate_held: bool,
}

impl Inner {
    fn cached_statement(&mut self, sql: &str) -> Result<Arc<CachedStatement>> {
        if let Some(entry) = self.statements.get(sql) {
            return Ok(entry.clone());
        }
        // The engine already keeps its own per-connection statement cache
        // (cleared on schema changes).  Preparing fresh here avoids Turso's
        // global statement cache returning a stale view-column snapshot after
        // a view is redefined with a different field list.
        let stmt = self
            .conn
            .prepare_single(sql)
            .map_err(|e| Error::from_turso(e, sql))?;
        let entry = CachedStatement::new(stmt, sql);
        self.statements.insert(sql.to_string(), entry.clone());
        Ok(entry)
    }

    fn clear_schema_caches(&mut self) {
        self.statements.clear();
        self.schema_generation = self.schema_generation.wrapping_add(1);
    }

    fn acquire_write(&mut self) {
        if let Some(gate) = &self.gate {
            if !self.gate_held {
                gate.acquire();
                self.gate_held = true;
            }
        }
    }

    fn release_write_if_autocommit(&mut self) {
        if self.gate_held && self.conn.get_auto_commit() {
            self.gate_held = false;
            if let Some(gate) = &self.gate {
                gate.release();
            }
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if self.gate_held {
            self.gate_held = false;
            if let Some(gate) = &self.gate {
                gate.release();
            }
        }
    }
}

static WRITE_GATES: LazyLock<Mutex<HashMap<String, Weak<WriteGate>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn write_gate_for(path: Option<&str>) -> Option<Arc<WriteGate>> {
    let path = path?;
    if path.is_empty() || path == ":memory:" {
        return None;
    }
    let mut gates = WRITE_GATES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    gates.retain(|_, gate| gate.strong_count() > 0);
    if let Some(gate) = gates.get(path).and_then(Weak::upgrade) {
        return Some(gate);
    }
    let gate = Arc::new(WriteGate::new());
    gates.insert(path.to_string(), Arc::downgrade(&gate));
    Some(gate)
}

/// Conservative read-only check used to keep reads outside the write gate.
fn sql_is_readonly(sql: &str) -> bool {
    let bytes = sql.as_bytes();
    let mut i = 0;
    loop {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i + 1 < bytes.len() && bytes[i] == b'-' && bytes[i + 1] == b'-' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else {
            break;
        }
    }
    let start = i;
    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
        i += 1;
    }
    let first = &sql[start..i];
    let select_like = first.eq_ignore_ascii_case("select")
        || first.eq_ignore_ascii_case("values")
        || first.eq_ignore_ascii_case("explain");
    let with_like = first.eq_ignore_ascii_case("with");
    if !select_like && !with_like {
        return false;
    }
    if !with_like {
        return true;
    }
    // A CTE may feed an INSERT/UPDATE/DELETE; scan tokens outside quotes and
    // comments for anything that can modify the database.
    let mut word = String::new();
    let flush = |word: &mut String| {
        if word.is_empty() {
            return false;
        }
        let modifying = word.eq_ignore_ascii_case("insert")
            || word.eq_ignore_ascii_case("update")
            || word.eq_ignore_ascii_case("delete")
            || word.eq_ignore_ascii_case("replace")
            || word.eq_ignore_ascii_case("create")
            || word.eq_ignore_ascii_case("drop")
            || word.eq_ignore_ascii_case("alter")
            || word.eq_ignore_ascii_case("reindex")
            || word.eq_ignore_ascii_case("vacuum")
            || word.eq_ignore_ascii_case("attach")
            || word.eq_ignore_ascii_case("detach");
        word.clear();
        modifying
    };
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\'' || b == b'"' || b == b'`' || b == b'[' {
            if flush(&mut word) {
                return false;
            }
            let close = if b == b'[' { b']' } else { b };
            i += 1;
            while i < bytes.len() {
                if bytes[i] == close {
                    if b != b'[' && i + 1 < bytes.len() && bytes[i + 1] == close {
                        i += 2;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            i += 1;
        } else if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            if flush(&mut word) {
                return false;
            }
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            if flush(&mut word) {
                return false;
            }
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else if b.is_ascii_alphanumeric() || b == b'_' {
            word.push(b as char);
            i += 1;
        } else {
            if flush(&mut word) {
                return false;
            }
            i += 1;
        }
    }
    !flush(&mut word)
}

struct QueryReply {
    column_count: usize,
    rows: Vec<Row<'static>>,
}

fn lock_statement(stmt: &StmtHandle) -> Result<std::sync::MutexGuard<'_, Box<TursoStatement>>> {
    stmt.lock()
        .map_err(|_| Error::Misuse("Turso statement mutex poisoned"))
}

fn to_core_value(value: types::Value) -> turso_sdk_kit::rsapi::Value {
    value.into()
}

fn from_core_value(value: turso_sdk_kit::rsapi::Value) -> types::Value {
    value.into()
}

fn bind_params(stmt: &mut TursoStatement, params: Vec<types::Value>, sql: &str) -> Result<()> {
    for (i, value) in params.into_iter().enumerate() {
        stmt.bind_positional(i + 1, to_core_value(value))
            .map_err(|e| Error::from_turso(e, sql))?;
    }
    Ok(())
}

static DATABASES: LazyLock<Mutex<HashMap<String, Weak<TursoDatabase>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn columns_of(stmt: &TursoStatement) -> Vec<Column> {
    let count = stmt.column_count();
    let mut columns = Vec::with_capacity(count);
    for i in 0..count {
        let name = stmt.column_name(i).unwrap_or_default();
        let decl_type = stmt.column_decltype(i);
        columns.push(Column { name, decl_type });
    }
    columns
}

fn database_config(path: &str, properties: &[&str]) -> TursoDatabaseConfig {
    TursoDatabaseConfig {
        path: path.to_string(),
        experimental_features: Some(properties.join(",")),
        async_io: false,
        encryption: None,
        vfs: IoBackend::Default,
        io: None,
        db_file: None,
        page_codec: None,
        open_flags: OpenFlags::default(),
    }
}

fn open_database(db: &TursoDatabase) -> Result<()> {
    loop {
        match db.open().map_err(|e| Error::from_turso(e, ""))? {
            IOResult::Done(()) => return Ok(()),
            IOResult::IO(completion) => {
                let io = db.io().map_err(|e| Error::from_turso(e, ""))?;
                completion
                    .wait(io.as_ref())
                    .map_err(|e| Error::from_turso(TursoError::from(e), ""))?;
            }
        }
    }
}

fn open_turso(path: Option<String>) -> Result<(Arc<TursoDatabase>, Arc<TursoConnection>)> {
    let path = path.unwrap_or_else(|| ":memory:".to_string());
    if path == ":memory:" || path.is_empty() {
        let db = TursoDatabase::new(database_config(":memory:", &["vacuum"]));
        open_database(&db)?;
        let conn = db.connect().map_err(|e| Error::from_turso(e, ""))?;
        return Ok((db, conn));
    }

    let cached = DATABASES
        .lock()
        .ok()
        .and_then(|cache| cache.get(&path).and_then(Weak::upgrade));
    let db = if let Some(db) = cached {
        db
    } else {
        let db = TursoDatabase::new(database_config(&path, &["vacuum", "views"]));
        open_database(&db)?;
        if let Ok(mut cache) = DATABASES.lock() {
            cache.insert(path, Arc::downgrade(&db));
        }
        db
    };
    let conn = db.connect().map_err(|e| Error::from_turso(e, ""))?;
    Ok((db, conn))
}

fn query_values(
    stmt: &mut TursoStatement,
    sql: &str,
    params: Vec<types::Value>,
    width: usize,
) -> Result<Vec<Vec<types::Value>>> {
    let result = (|| -> Result<Vec<Vec<types::Value>>> {
        bind_params(stmt, params, sql)?;
        let mut out = Vec::new();
        loop {
            match stmt.step(None).map_err(|e| Error::from_turso(e, sql))? {
                TursoStatusCode::Row => {
                    let mut values = Vec::with_capacity(width);
                    for i in 0..width {
                        let value = stmt.row_value(i).map_err(|e| Error::from_turso(e, sql))?;
                        values.push(from_core_value(value));
                    }
                    out.push(values);
                }
                TursoStatusCode::Done => break,
                TursoStatusCode::Io => {
                    stmt.run_io().map_err(|e| Error::from_turso(e, sql))?;
                }
            }
        }
        Ok(out)
    })();
    // Reset after use so cursor state (including virtual table cursors whose
    // helper statements hold the nested guard) is dropped.
    let _ = stmt.reset();
    result
}

fn run_query(
    stmt: &StmtHandle,
    sql: &str,
    params: Vec<types::Value>,
    names: Arc<Vec<String>>,
    width: usize,
    table_info: bool,
) -> Result<QueryReply> {
    let mut stmt = lock_statement(stmt)?;
    let mut out = Vec::new();
    let result = (|| -> Result<()> {
        bind_params(&mut stmt, params, sql)?;
        loop {
            match stmt.step(None).map_err(|e| Error::from_turso(e, sql))? {
                TursoStatusCode::Row => {
                    let mut values = Vec::with_capacity(width);
                    for i in 0..width {
                        let value = stmt.row_value(i).map_err(|e| Error::from_turso(e, sql))?;
                        values.push(from_core_value(value));
                    }
                    if table_info {
                        normalize_default_columns(names.as_slice(), &mut values);
                    }
                    out.push(Row {
                        columns: names.clone(),
                        values,
                        _marker: PhantomData,
                    });
                }
                TursoStatusCode::Done => break,
                TursoStatusCode::Io => {
                    stmt.run_io().map_err(|e| Error::from_turso(e, sql))?;
                }
            }
        }
        Ok(())
    })();
    // Reset cached statements after use so cursor state (including virtual
    // table cursors whose helper statements hold the nested guard) is dropped.
    let _ = stmt.reset();
    result?;
    Ok(QueryReply {
        column_count: width,
        rows: out,
    })
}

fn run_query_row(
    stmt: &StmtHandle,
    sql: &str,
    params: Vec<types::Value>,
    names: &[String],
    table_info: bool,
) -> Result<Option<Vec<types::Value>>> {
    let mut stmt = lock_statement(stmt)?;
    let width = names.len();
    let mut first = None;
    let result = (|| -> Result<()> {
        bind_params(&mut stmt, params, sql)?;
        loop {
            match stmt.step(None).map_err(|e| Error::from_turso(e, sql))? {
                TursoStatusCode::Row => {
                    let mut values = Vec::with_capacity(width);
                    for i in 0..width {
                        let value = stmt.row_value(i).map_err(|e| Error::from_turso(e, sql))?;
                        values.push(from_core_value(value));
                    }
                    if table_info {
                        normalize_default_columns(names, &mut values);
                    }
                    first = Some(values);
                    break;
                }
                TursoStatusCode::Done => break,
                TursoStatusCode::Io => {
                    stmt.run_io().map_err(|e| Error::from_turso(e, sql))?;
                }
            }
        }
        Ok(())
    })();
    let _ = stmt.reset();
    result?;
    Ok(first)
}

fn run_execute(stmt: &StmtHandle, sql: &str, params: Vec<types::Value>) -> Result<u64> {
    let mut stmt = lock_statement(stmt)?;
    let result = (|| -> Result<u64> {
        bind_params(&mut stmt, params, sql)?;
        let execution = stmt.execute(None).map_err(|e| Error::from_turso(e, sql))?;
        Ok(execution.rows_changed)
    })();
    let _ = stmt.reset();
    result
}

fn run_batch(conn: &TursoConnection, sql: &str) -> Result<()> {
    if sql.trim().is_empty() {
        return Ok(());
    }
    let mut remaining = sql;
    while let Some((mut stmt, offset)) = conn
        .prepare_first(remaining)
        .map_err(|e| Error::from_turso(e, remaining))?
    {
        let result = (|| -> Result<()> {
            stmt.reset().map_err(|e| Error::from_turso(e, remaining))?;
            stmt.execute(None)
                .map_err(|e| Error::from_turso(e, remaining))?;
            Ok(())
        })();
        let _ = stmt.reset();
        result?;
        remaining = &remaining[offset..];
    }
    Ok(())
}

fn query_changes(inner: &mut Inner) -> Result<usize> {
    let cached = inner.cached_statement("SELECT changes()")?;
    let mut stmt = lock_statement(&cached.stmt)?;
    let result = (|| -> Result<usize> {
        let mut changes = 0i64;
        for values in query_values(&mut stmt, "", Vec::new(), 1)? {
            if let Some(value) = values.into_iter().next() {
                match value {
                    types::Value::Integer(v) => changes = v,
                    types::Value::Real(v) => changes = v as i64,
                    _ => {}
                }
            }
        }
        Ok(changes.max(0) as usize)
    })();
    let _ = stmt.reset();
    result
}

fn is_schema_change(sql: &str) -> bool {
    sql.split(';').any(|statement| {
        let first = statement.split_whitespace().next().unwrap_or("");
        first.eq_ignore_ascii_case("create")
            || first.eq_ignore_ascii_case("alter")
            || first.eq_ignore_ascii_case("drop")
            || first.eq_ignore_ascii_case("pragma")
            || first.eq_ignore_ascii_case("vacuum")
            || first.eq_ignore_ascii_case("attach")
            || first.eq_ignore_ascii_case("detach")
    })
}

#[derive(Clone)]
pub struct Connection {
    inner: Arc<Mutex<Inner>>,
    path: Option<Arc<str>>,
}

impl Connection {
    fn open_path(path: Option<String>) -> Result<Self> {
        let (db, conn) = open_turso(path.clone())?;
        Ok(Self {
            inner: Arc::new(Mutex::new(Inner {
                statements: HashMap::new(),
                schema_generation: 0,
                conn,
                _db: db,
                last_insert_rowid: 0,
                changes: 0,
                gate: write_gate_for(path.as_deref()),
                gate_held: false,
            })),
            path: path.map(Arc::from),
        })
    }

    fn lock_inner(&self) -> Result<std::sync::MutexGuard<'_, Inner>> {
        self.inner
            .lock()
            .map_err(|_| Error::Misuse("Turso connection mutex poisoned"))
    }

    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|_| Error::InvalidPath)?;
            }
        }
        let Some(path) = path.to_str() else {
            return Err(Error::InvalidPath);
        };
        if path != ":memory:" && !path.is_empty() {
            if let Some(parent) = Path::new(path).parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent).map_err(|_| Error::InvalidPath)?;
                }
            }
        }
        Self::open_path(Some(path.to_string()))
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::open_path(Some(":memory:".to_string()))
    }

    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    pub fn busy_timeout(&self, timeout: Duration) -> Result<()> {
        let inner = self.lock_inner()?;
        inner.conn.set_busy_timeout(timeout);
        Ok(())
    }

    pub fn pragma_update<V: ToSql>(
        &self,
        _schema: Option<&str>,
        pragma: &str,
        value: V,
    ) -> Result<()> {
        let value = value.to_sql()?;
        let literal = match value {
            types::Value::Null => "NULL".to_string(),
            types::Value::Integer(v) => v.to_string(),
            types::Value::Real(v) => v.to_string(),
            types::Value::Text(v) => format!("'{}'", v.replace('\'', "''")),
            types::Value::Blob(_) => return Err(Error::Unsupported("blob pragma value")),
        };
        self.execute_batch(&format!("PRAGMA {pragma} = {literal}"))
    }

    pub fn execute<P: IntoParams>(&self, sql: &str, params: P) -> Result<usize> {
        let params = params.into_params()?;
        let mut inner = self.lock_inner()?;
        inner.acquire_write();
        let result = inner.cached_statement(sql).and_then(|cached| {
            run_execute(&cached.stmt, sql, params).map(|changes| (changes, cached))
        });
        inner.release_write_if_autocommit();
        let (changes, cached) = result?;
        inner.changes = changes as usize;
        inner.last_insert_rowid = inner.conn.last_insert_rowid();
        if cached.info.schema_change {
            inner.clear_schema_caches();
        }
        Ok(changes as usize)
    }

    pub fn execute_batch(&self, sql: &str) -> Result<()> {
        let mut inner = self.lock_inner()?;
        inner.acquire_write();
        let result = run_batch(&inner.conn, sql);
        let changes = if result.is_ok() {
            query_changes(&mut inner).ok()
        } else {
            None
        };
        inner.release_write_if_autocommit();
        result?;
        if let Some(changes) = changes {
            inner.changes = changes;
        }
        inner.last_insert_rowid = inner.conn.last_insert_rowid();
        if is_schema_change(sql) {
            inner.clear_schema_caches();
        }
        Ok(())
    }

    pub fn prepare(&self, sql: &str) -> Result<Statement> {
        let inner = self.lock_inner()?;
        let stmt = inner
            .conn
            .prepare_single(sql)
            .map_err(|e| Error::from_turso(e, sql))?;
        Ok(Statement {
            inner: self.inner.clone(),
            cached: CachedStatement::new(stmt, sql),
            schema_generation: inner.schema_generation,
        })
    }

    pub fn prepare_cached(&self, sql: &str) -> Result<Statement> {
        let mut inner = self.lock_inner()?;
        let cached = inner.cached_statement(sql)?;
        Ok(Statement {
            inner: self.inner.clone(),
            cached,
            schema_generation: inner.schema_generation,
        })
    }

    pub fn query_row<P, F, T>(&self, sql: &str, params: P, f: F) -> Result<T>
    where
        P: IntoParams,
        F: FnOnce(&Row<'_>) -> Result<T>,
    {
        let params = params.into_params()?;
        let mut inner = self.lock_inner()?;
        let result = inner.cached_statement(sql).and_then(|cached| {
            let info = &cached.info;
            if info.table_info {
                validate_table_info_views(&inner.conn, sql, &params)?;
            }
            if !info.readonly {
                inner.acquire_write();
            }
            run_query_row(&cached.stmt, sql, params, &info.names, info.table_info)
                .map(|values| (info.names.clone(), values))
        });
        inner.release_write_if_autocommit();
        let (columns, values) = result?;
        inner.last_insert_rowid = inner.conn.last_insert_rowid();
        drop(inner);
        let values = values.ok_or(Error::QueryReturnedNoRows)?;
        let row = Row {
            columns,
            values,
            _marker: PhantomData,
        };
        f(&row)
    }

    pub fn last_insert_rowid(&self) -> i64 {
        self.inner
            .lock()
            .map(|inner| inner.last_insert_rowid)
            .unwrap_or(0)
    }

    pub fn changes(&self) -> usize {
        self.inner.lock().map(|inner| inner.changes).unwrap_or(0)
    }

    pub fn transaction(&mut self) -> Result<Transaction<'_>> {
        self.execute_batch("BEGIN")?;
        Ok(Transaction {
            conn: self,
            active: true,
        })
    }

    pub fn create_scalar_function<F, T>(
        &self,
        _name: &str,
        _n_arg: i32,
        _flags: functions::FunctionFlags,
        _func: F,
    ) -> Result<()>
    where
        F: for<'a> Fn(&functions::Context<'a>) -> Result<T> + Send + 'static,
        T: ToSql,
    {
        // Turso already provides SQLite's built-in math functions.
        Ok(())
    }
}

pub struct Transaction<'conn> {
    conn: &'conn mut Connection,
    active: bool,
}

impl<'conn> Transaction<'conn> {
    pub fn commit(mut self) -> Result<()> {
        self.conn.execute_batch("COMMIT")?;
        self.active = false;
        Ok(())
    }

    pub fn rollback(mut self) -> Result<()> {
        self.conn.execute_batch("ROLLBACK")?;
        self.active = false;
        Ok(())
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if self.active {
            let _ = self.conn.execute_batch("ROLLBACK");
        }
    }
}

impl std::ops::Deref for Transaction<'_> {
    type Target = Connection;

    fn deref(&self) -> &Self::Target {
        self.conn
    }
}

impl std::ops::DerefMut for Transaction<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.conn
    }
}

pub struct Statement {
    inner: Arc<Mutex<Inner>>,
    cached: Arc<CachedStatement>,
    schema_generation: u64,
}

impl Statement {
    pub fn column_count(&self) -> usize {
        self.cached.info.columns.len()
    }

    pub fn column_name(&self, idx: usize) -> Result<String> {
        self.cached
            .info
            .columns
            .get(idx)
            .map(|c| c.name.clone())
            .ok_or(Error::InvalidColumnIndex(idx))
    }

    pub fn column_names(&self) -> Vec<String> {
        self.cached
            .info
            .columns
            .iter()
            .map(|c| c.name.clone())
            .collect()
    }

    pub fn columns(&self) -> Vec<Column> {
        self.cached.info.columns.as_ref().clone()
    }

    fn refresh_statement(
        cached: &mut Arc<CachedStatement>,
        schema_generation: &mut u64,
        inner: &mut Inner,
    ) -> Result<()> {
        if *schema_generation == inner.schema_generation {
            return Ok(());
        }
        *cached = inner.cached_statement(&cached.info.sql)?;
        *schema_generation = inner.schema_generation;
        Ok(())
    }

    fn query_reply<P: IntoParams>(&mut self, params: P) -> Result<QueryReply> {
        let params = params.into_params()?;
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| Error::Misuse("Turso connection mutex poisoned"))?;
        Self::refresh_statement(&mut self.cached, &mut self.schema_generation, &mut inner)?;
        let result = (|| -> Result<QueryReply> {
            let cached = &self.cached;
            let info = &cached.info;
            if info.table_info {
                validate_table_info_views(&inner.conn, &info.sql, &params)?;
            }
            if !info.readonly {
                inner.acquire_write();
            }
            run_query(
                &cached.stmt,
                &info.sql,
                params,
                info.names.clone(),
                info.columns.len(),
                info.table_info,
            )
        })();
        inner.release_write_if_autocommit();
        let reply = result?;
        inner.last_insert_rowid = inner.conn.last_insert_rowid();
        Ok(reply)
    }

    pub fn query<P: IntoParams>(&mut self, params: P) -> Result<Rows> {
        let reply = self.query_reply(params)?;
        let column_count = reply.column_count;
        Ok(Rows {
            rows: reply.rows.into_iter(),
            current: None,
            column_count,
        })
    }

    pub fn query_map<P: IntoParams, F, T>(
        &mut self,
        params: P,
        f: F,
    ) -> Result<MappedRows<'_, F>>
    where
        F: FnMut(&Row<'_>) -> Result<T>,
    {
        Ok(MappedRows {
            rows: self.query_reply(params)?.rows.into_iter(),
            f,
        })
    }

    pub fn query_row<P: IntoParams, F, T>(&mut self, params: P, f: F) -> Result<T>
    where
        F: FnOnce(&Row) -> Result<T>,
    {
        let params = params.into_params()?;
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| Error::Misuse("Turso connection mutex poisoned"))?;
        Self::refresh_statement(&mut self.cached, &mut self.schema_generation, &mut inner)?;
        let result = (|| -> Result<Option<Vec<types::Value>>> {
            let cached = &self.cached;
            let info = &cached.info;
            if info.table_info {
                validate_table_info_views(&inner.conn, &info.sql, &params)?;
            }
            if !info.readonly {
                inner.acquire_write();
            }
            run_query_row(
                &cached.stmt,
                &info.sql,
                params,
                &info.names,
                info.table_info,
            )
        })();
        inner.release_write_if_autocommit();
        let values = result?;
        inner.last_insert_rowid = inner.conn.last_insert_rowid();
        let columns = self.cached.info.names.clone();
        drop(inner);
        let values = values.ok_or(Error::QueryReturnedNoRows)?;
        let row = Row {
            columns,
            values,
            _marker: PhantomData,
        };
        f(&row)
    }

    pub fn execute<P: IntoParams>(&mut self, params: P) -> Result<usize> {
        let params = params.into_params()?;
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| Error::Misuse("Turso connection mutex poisoned"))?;
        Self::refresh_statement(&mut self.cached, &mut self.schema_generation, &mut inner)?;
        inner.acquire_write();
        let result = run_execute(&self.cached.stmt, &self.cached.info.sql, params);
        inner.release_write_if_autocommit();
        let changes = result?;
        inner.changes = changes as usize;
        inner.last_insert_rowid = inner.conn.last_insert_rowid();
        if self.cached.info.schema_change {
            inner.clear_schema_caches();
        }
        Ok(changes as usize)
    }

    pub fn reset(&mut self) -> Result<()> {
        Ok(())
    }

    pub fn finalize(self) -> Result<()> {
        Ok(())
    }
}

pub mod functions {
    use std::marker::PhantomData;
    use std::ops::{BitOr, BitOrAssign};

    use super::{FromSql, Result, ToSql};

    #[derive(Clone, Copy, Debug, Default)]
    pub struct FunctionFlags {
        flags: i32,
    }

    impl FunctionFlags {
        pub const SQLITE_UTF8: FunctionFlags = FunctionFlags { flags: 1 };
        pub const SQLITE_DETERMINISTIC: FunctionFlags = FunctionFlags { flags: 0x800 };
        pub const SQLITE_DIRECTONLY: FunctionFlags = FunctionFlags { flags: 0x80000 };
        pub const SQLITE_INNOCUOUS: FunctionFlags = FunctionFlags { flags: 0x200000 };
    }

    impl BitOr for FunctionFlags {
        type Output = FunctionFlags;

        fn bitor(self, rhs: Self) -> Self::Output {
            FunctionFlags {
                flags: self.flags | rhs.flags,
            }
        }
    }

    impl BitOrAssign for FunctionFlags {
        fn bitor_assign(&mut self, rhs: Self) {
            self.flags |= rhs.flags;
        }
    }

    pub struct Context<'a> {
        _marker: PhantomData<&'a ()>,
    }

    impl<'a> Context<'a> {
        pub fn get<T: FromSql>(&self, _idx: usize) -> Result<T> {
            Ok(T::column_result(super::types::ValueRef::Null)?)
        }

        pub fn len(&self) -> usize {
            0
        }

        pub fn is_empty(&self) -> bool {
            true
        }
    }

    pub fn register_math_functions_placeholder<T: ToSql>() {}
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_statement_refreshes_after_table_schema_change() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE items (id TEXT PRIMARY KEY, name TEXT);
             INSERT INTO items VALUES ('1', 'one'), ('2', 'two');",
        )
        .unwrap();

        let mut stmt = conn
            .prepare_cached("SELECT * FROM items ORDER BY id")
            .unwrap();
        assert_eq!(stmt.column_count(), 2);
        {
            let mut rows = stmt.query([]).unwrap();
            assert_eq!(rows.column_count(), 2);
            let row = rows.next().unwrap().unwrap();
            assert_eq!(row.get::<_, String>("name").unwrap(), "one");
        }

        // Recreate the table with an extra column so the cached handle has a
        // stale column/plan snapshot that must be discarded.
        conn.execute_batch(
            "DROP TABLE items;
             CREATE TABLE items (id TEXT PRIMARY KEY, name TEXT, note TEXT);
             INSERT INTO items VALUES ('1', 'one', 'n'), ('2', 'two', 'm');",
        )
        .unwrap();

        let mut rows = stmt.query([]).unwrap();
        assert_eq!(rows.column_count(), 3);
        let row = rows.next().unwrap().unwrap();
        assert_eq!(row.get::<_, String>("note").unwrap(), "n");
        assert_eq!(stmt.column_count(), 3);
    }

    #[test]
    fn cached_statement_refreshes_after_view_redefinition() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE base (id INTEGER PRIMARY KEY, label TEXT);
             INSERT INTO base VALUES (1, 'one');
             CREATE VIEW v AS SELECT id, label FROM base;",
        )
        .unwrap();

        let mut stmt = conn.prepare_cached("SELECT * FROM v ORDER BY id").unwrap();
        {
            let mut rows = stmt.query([]).unwrap();
            assert_eq!(rows.column_count(), 2);
            let row = rows.next().unwrap().unwrap();
            assert_eq!(row.get::<_, String>("label").unwrap(), "one");
        }

        conn.execute_batch(
            "DROP VIEW v;
             CREATE VIEW v AS SELECT id, label, 'extra' AS extra FROM base;",
        )
        .unwrap();

        let mut rows = stmt.query([]).unwrap();
        assert_eq!(rows.column_count(), 3);
        let row = rows.next().unwrap().unwrap();
        assert_eq!(row.get::<_, String>("extra").unwrap(), "extra");
        assert_eq!(stmt.column_count(), 3);
    }

    #[test]
    fn prepared_statements_reuse_and_refresh_after_schema_change() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT);")
            .unwrap();

        let mut insert = conn.prepare("INSERT INTO t (v) VALUES (?1)").unwrap();
        assert_eq!(insert.execute(["a"]).unwrap(), 1);
        assert_eq!(insert.execute(["b"]).unwrap(), 1);
        assert_eq!(conn.changes(), 1);
        assert_eq!(conn.last_insert_rowid(), 2);

        let mut select = conn.prepare("SELECT * FROM t ORDER BY id").unwrap();
        assert_eq!(select.column_count(), 2);
        {
            let mut rows = select.query([]).unwrap();
            assert_eq!(rows.next().unwrap().unwrap().get::<_, String>("v").unwrap(), "a");
            assert_eq!(rows.next().unwrap().unwrap().get::<_, String>("v").unwrap(), "b");
            assert!(rows.next().unwrap().is_none());
        }

        conn.execute_batch(
            "DROP TABLE t;
             CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT, extra TEXT);
             INSERT INTO t VALUES (1, 'a', 'x');",
        )
        .unwrap();

        let mut rows = select.query([]).unwrap();
        assert_eq!(rows.column_count(), 3);
        let row = rows.next().unwrap().unwrap();
        assert_eq!(row.get::<_, String>("extra").unwrap(), "x");
        assert_eq!(select.column_count(), 3);
    }

    #[test]
    fn query_row_reads_first_row_and_statement_can_be_reused() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT);
             INSERT INTO t VALUES (1, 'a'), (2, 'b'), (3, 'c');",
        )
        .unwrap();

        let mut stmt = conn
            .prepare_cached("SELECT v FROM t WHERE id >= ?1 ORDER BY id")
            .unwrap();
        let first: String = stmt.query_row([1], |row| row.get(0)).unwrap();
        assert_eq!(first, "a");
        let second: String = stmt.query_row([1], |row| row.get(0)).unwrap();
        assert_eq!(second, "a");
        let skipped: String = stmt.query_row([2], |row| row.get(0)).unwrap();
        assert_eq!(skipped, "b");

        let direct: String = conn
            .query_row("SELECT v FROM t ORDER BY id", [], |row| row.get(0))
            .unwrap();
        assert_eq!(direct, "a");
        let error = stmt
            .query_row([99], |row| row.get::<_, String>(0))
            .unwrap_err();
        assert!(matches!(error, Error::QueryReturnedNoRows));
    }

    #[test]
    fn failed_write_resets_statement_and_releases_write_gate() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT);")
            .unwrap();

        let mut insert = conn
            .prepare_cached("INSERT INTO t (id, v) VALUES (?1, ?2)")
            .unwrap();
        assert_eq!(insert.execute((1, "a")).unwrap(), 1);
        let error = insert.execute((1, "duplicate")).unwrap_err();
        assert!(matches!(
            error,
            Error::SqliteFailure(ref err, _) if err.code == SQLITE_CONSTRAINT
        ));
        assert_eq!(insert.execute((2, "b")).unwrap(), 1);

        let count: i64 = conn
            .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 2);
    }

    #[test]
    fn execute_batch_tracks_changes_with_cached_changes_statement() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT);
             INSERT INTO t VALUES (1, 'a'), (2, 'b');",
        )
        .unwrap();
        assert_eq!(conn.changes(), 2);

        conn.execute_batch("BEGIN; INSERT INTO t VALUES (3, 'c'); COMMIT;")
            .unwrap();
        assert_eq!(conn.changes(), 1);

        conn.execute_batch("BEGIN; UPDATE t SET v = 'z' WHERE id IN (1, 2); COMMIT;")
            .unwrap();
        assert_eq!(conn.changes(), 2);
        assert!(conn
            .inner
            .lock()
            .unwrap()
            .statements
            .contains_key("SELECT changes()"));
    }
}
