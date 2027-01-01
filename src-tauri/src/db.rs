//! Nạp Excel vào DuckDB in-memory và chạy câu SQL do AI sinh ra.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};

use calamine::Data;
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime};
use duckdb::{
    appender_params_from_iter, params,
    types::{TimeUnit, Value},
    Connection, InterruptHandle,
};
use serde::{Serialize, Serializer};

use crate::{
    error::{from_duckdb, AppError, Result},
    excel::{self, SheetData, MAX_ROWS},
    text::{alias, fold, Language},
};

const SAMPLE_ROWS: usize = 3;
const SAMPLE_CHARS: usize = 60;
/// Cột chữ có ít giá trị khác nhau thì liệt kê hết cho AI, để nó không tự nghĩ ra giá trị khi lọc.
const MAX_VALUES: usize = 12;
const MAX_VALUES_CHARS: usize = 220;
const DATE_HINT: &str = "ngày lưu dạng chữ dd/mm/yyyy, khi so sánh dùng try_strptime({}, '%d/%m/%Y')";

/// Ngày thật bị lẫn vài ô chữ (vd dòng "Tổng") nên cả cột thành chữ, ngày được ghi dạng 2026-12-31.
const MIXED_DATE_HINT: &str = "ngày lẫn chữ, khi so sánh dùng TRY_CAST({} AS DATE)";

/// So sánh chữ không phân biệt hoa thường, có dấu hay không dấu.
const MACROS: &str = "
CREATE MACRO bo_dau(s) AS lower(replace(replace(strip_accents(trim(s::VARCHAR)), 'đ', 'd'), 'Đ', 'D'));
CREATE MACRO bang(a, b) AS bo_dau(a) = bo_dau(b);
CREATE MACRO chua(a, b) AS contains(bo_dau(a), bo_dau(b));
";

/// SQL do AI viết là dữ liệu không tin cậy (nội dung ô Excel có thể "dạy" AI làm bậy),
/// nên khoá mọi đường ra file và mạng trước khi chạy câu nào.
const LOCKDOWN: &str = "
SET memory_limit = '4GB';
SET temp_directory = '';
SET autoinstall_known_extensions = false;
SET autoload_known_extensions = false;
SET enable_external_access = false;
SET lock_configuration = true;
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColumnType {
    Integer,
    Double,
    Boolean,
    Date,
    Timestamp,
    Text,
}

impl ColumnType {
    fn sql(self) -> &'static str {
        match self {
            Self::Integer => "BIGINT",
            Self::Double => "DOUBLE",
            Self::Boolean => "BOOLEAN",
            Self::Date => "DATE",
            Self::Timestamp => "TIMESTAMP",
            Self::Text => "VARCHAR",
        }
    }
}

/// Vai trò của cột khi phân tích tổng quan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnRole {
    Measure,
    Group,
    Date,
    Other,
}

#[derive(Debug, Clone)]
pub struct Column {
    pub name: String,
    pub alias: String,
    kind: ColumnType,
    hint: Option<&'static str>,
    /// Mọi giá trị của cột phân loại ngắn; rỗng với các cột khác.
    pub values: Vec<String>,
}

impl Column {
    pub fn role(&self) -> ColumnRole {
        match self.kind {
            ColumnType::Integer | ColumnType::Double if is_code(&self.name) => ColumnRole::Other,
            ColumnType::Integer | ColumnType::Double => ColumnRole::Measure,
            ColumnType::Date | ColumnType::Timestamp => ColumnRole::Date,
            ColumnType::Text if matches!(self.hint, Some(DATE_HINT | MIXED_DATE_HINT)) => ColumnRole::Date,
            ColumnType::Text if self.hint.is_none() => ColumnRole::Group,
            _ => ColumnRole::Other,
        }
    }

    /// Cột ngày thật, không phải chữ trông giống ngày.
    pub fn is_date(&self) -> bool {
        matches!(self.kind, ColumnType::Date | ColumnType::Timestamp)
    }

    /// Biểu thức SQL đọc cột này như một ngày.
    pub fn date_sql(&self) -> String {
        match self.kind {
            ColumnType::Text if self.hint == Some(MIXED_DATE_HINT) => format!("TRY_CAST(\"{}\" AS DATE)", self.alias),
            ColumnType::Text => format!("try_strptime(\"{}\", '%d/%m/%Y')", self.alias),
            _ => format!("\"{}\"", self.alias),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Table {
    pub name: String,
    pub alias: String,
    pub columns: Vec<Column>,
    pub row_count: usize,
    total_row_removed: bool,
    samples: Vec<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
}

impl Stamp {
    fn of(path: &Path) -> Result<Self> {
        let meta = std::fs::metadata(path).map_err(|e| AppError::io("file_read", &e))?;
        Ok(Self { modified: meta.modified().ok(), len: meta.len() })
    }
}

pub struct WorkbookDb {
    pub path: PathBuf,
    pub tables: Vec<Table>,
    pub interrupt: Arc<InterruptHandle>,
    /// Ngôn ngữ của chữ app tự đặt: tên cột tính toán, nhận xét, tên Sheet kết quả.
    pub language: Language,
    stamp: Stamp,
    conn: Mutex<Connection>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ColumnFormat {
    Plain,
    Integer,
    Decimal,
    Date,
    DateTime,
}

#[derive(Debug, Clone, Serialize)]
pub struct OutputColumn {
    pub name: String,
    pub format: ColumnFormat,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Null,
    Bool(bool),
    Int(i128),
    Float(f64),
    DateTime(NaiveDateTime),
    Text(String),
}

impl Serialize for Cell {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_none(),
            Self::Bool(value) => serializer.serialize_bool(*value),
            // JavaScript chỉ giữ chính xác số nguyên tới 2^53.
            Self::Int(value) if value.abs() > 1 << 53 => serializer.collect_str(value),
            Self::Int(value) => serializer.serialize_i64(*value as i64),
            Self::Float(value) => serializer.serialize_f64(*value),
            Self::DateTime(value) => {
                let pattern = if value.time() == NaiveTime::MIN { "%d/%m/%Y" } else { "%d/%m/%Y %H:%M" };
                serializer.collect_str(&value.format(pattern))
            }
            Self::Text(value) => serializer.serialize_str(value),
        }
    }
}

#[derive(Debug, Clone)]
pub struct QueryOutput {
    pub columns: Vec<OutputColumn>,
    pub rows: Vec<Vec<Cell>>,
}

impl Table {
    pub fn describe(&self, with_samples: bool) -> String {
        let mut out = format!("Bảng {} (Sheet \"{}\", {} dòng)\n", self.alias, self.name, self.row_count);
        for column in &self.columns {
            out += &format!("  {} {} -- \"{}\"", column.alias, column.kind.sql(), column.name);
            if let Some(hint) = column.hint {
                out += &format!("; {}", hint.replace("{}", &column.alias));
            }
            if with_samples && !column.values.is_empty() {
                let values: Vec<_> = column.values.iter().map(|value| format!("'{}'", value.replace('\'', "''"))).collect();
                out += &format!("; chỉ có các giá trị: {}", values.join(", "));
            }
            out.push('\n');
        }
        if with_samples && !self.samples.is_empty() {
            out += "  Dòng mẫu:\n";
            for row in &self.samples {
                out += &format!("  | {} |\n", row.join(" | "));
            }
        }
        out.push('\n');
        out
    }
}

impl WorkbookDb {
    pub fn load(path: &Path, language: Language) -> Result<Self> {
        let stamp = Stamp::of(path)?;
        Self::build(path, stamp, excel::read(path, language)?, language)
    }

    /// File trên đĩa vẫn y như lúc nạp?
    pub fn is_fresh(&self) -> bool {
        Stamp::of(&self.path).is_ok_and(|stamp| stamp == self.stamp)
    }

    fn build(path: &Path, stamp: Stamp, sheets: Vec<SheetData>, language: Language) -> Result<Self> {
        let load_error = |e: duckdb::Error| AppError::new("load_failed").detail(e);
        let conn = Connection::open_in_memory().map_err(load_error)?;
        conn.execute_batch(MACROS).map_err(load_error)?;
        let reserved = reserved_words(&conn).map_err(load_error)?;

        let mut tables = Vec::new();
        let mut taken = HashSet::new();
        for (i, sheet) in sheets.into_iter().enumerate() {
            let name = alias(&sheet.name, &format!("sheet_{}", i + 1), &mut taken, &reserved);
            tables.push(load_sheet(&conn, sheet, name, &reserved).map_err(load_error)?);
        }
        conn.execute_batch(LOCKDOWN).map_err(load_error)?;
        Ok(Self {
            path: path.to_path_buf(),
            tables,
            interrupt: conn.interrupt_handle(),
            language,
            stamp,
            conn: Mutex::new(conn),
        })
    }

    /// Mô tả gửi cho AI: schema, 3 dòng mẫu và các giá trị của cột phân loại ngắn.
    pub fn schema_prompt(&self, with_samples: bool) -> String {
        self.tables.iter().map(|table| table.describe(with_samples)).collect()
    }

    /// Những Sheet mà câu SQL lấy dữ liệu.
    pub fn used_tables(&self, sql: &str) -> Vec<&Table> {
        let conn = self.conn.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        parse(&conn, sql).map(|parsed| self.tables_in(&parsed)).unwrap_or_default()
    }

    fn tables_in(&self, parsed: &serde_json::Value) -> Vec<&Table> {
        let mut names = HashSet::new();
        collect_table_names(parsed, &mut names);
        self.tables.iter().filter(|table| names.contains(&table.alias)).collect()
    }

    /// Những Sheet mà câu SQL có dùng và đã bị bỏ dòng tổng cộng khi nạp.
    pub fn trimmed_sheets(&self, sql: &str) -> Vec<String> {
        self.used_tables(sql).into_iter().filter(|t| t.total_row_removed).map(|t| t.name.clone()).collect()
    }

    /// Cây cú pháp của câu SELECT, theo định dạng JSON của DuckDB.
    pub fn parse(&self, sql: &str) -> Result<serde_json::Value> {
        ensure_single_select(&self.conn.lock().unwrap_or_else(|poisoned| poisoned.into_inner()), sql)
    }

    /// Ngược lại với `parse`.
    pub fn unparse(&self, statement: &serde_json::Value) -> Result<String> {
        let conn = self.conn.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        conn.query_row("SELECT json_deserialize_sql(?::JSON)", params![statement.to_string()], |row| row.get(0))
            .map_err(|e| from_duckdb(&e.to_string()))
    }

    pub fn table(&self, alias: &str) -> Option<&Table> {
        self.tables.iter().find(|table| table.alias == alias)
    }

    pub fn query(&self, sql: &str) -> Result<QueryOutput> {
        let conn = self.conn.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let parsed = ensure_single_select(&conn, sql)?;
        let error = |e: duckdb::Error| from_duckdb(&e.to_string());

        let mut statement = conn.prepare(sql).map_err(error)?;
        let mut cursor = statement.query([]).map_err(error)?;
        let names = cursor.as_ref().map(|s| s.column_names()).unwrap_or_default();
        let mut rows = Vec::new();
        while let Some(row) = cursor.next().map_err(error)? {
            if rows.len() == MAX_ROWS {
                return Err(AppError::new("too_many_rows"));
            }
            let cells = (0..names.len()).map(|i| row.get::<_, Value>(i).map(|value| Cell::new(value, self.language)));
            rows.push(cells.collect::<duckdb::Result<Vec<_>>>().map_err(error)?);
        }

        let titles = original_titles(&self.tables_in(&parsed));
        // Số dùng để chia nhóm là mã (đại lý 32005), không phải số lượng.
        let node = &parsed["statements"][0]["node"];
        let grouped = node["group_expressions"].as_array().is_some_and(|list| !list.is_empty());
        let items = node["select_list"].as_array().filter(|items| grouped && items.len() == names.len());
        let is_key = |i: usize| items.is_some_and(|items| items[i]["type"] == "COLUMN_REF");
        let columns = names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let name = display_name(name, &titles, self.language);
                let format = match column_format(&name, rows.iter().map(|row| &row[i])) {
                    ColumnFormat::Integer if is_key(i) => ColumnFormat::Plain,
                    format => format,
                };
                OutputColumn { name, format }
            })
            .collect();
        Ok(QueryOutput { columns, rows })
    }
}

/// alias an toàn → tên cột gốc trong Excel. Chỉ xét Sheet đang dùng: Sheet khác có thể có cột trùng alias mà tên khác.
fn original_titles<'a>(tables: &[&'a Table]) -> HashMap<&'a str, &'a str> {
    let columns = tables.iter().flat_map(|table| &table.columns);
    columns.map(|column| (column.alias.as_str(), column.name.as_str())).collect()
}

fn reserved_words(conn: &Connection) -> duckdb::Result<HashSet<String>> {
    let mut statement =
        conn.prepare("SELECT keyword_name FROM duckdb_keywords() WHERE keyword_category <> 'unreserved'")?;
    let words = statement.query_map([], |row| row.get(0))?;
    words.collect()
}

fn load_sheet(
    conn: &Connection,
    sheet: SheetData,
    table: String,
    reserved: &HashSet<String>,
) -> duckdb::Result<Table> {
    let mut taken = HashSet::new();
    let columns: Vec<Column> = sheet
        .headers
        .into_iter()
        .enumerate()
        .map(|(i, name)| {
            let cells = || sheet.rows.iter().map(move |row| &row[i]);
            let kind = infer(cells());
            let hint = (kind == ColumnType::Text).then(|| text_hint(cells())).flatten();
            Column {
                alias: alias(&name, &format!("cot_{}", i + 1), &mut taken, reserved),
                values: if kind == ColumnType::Text && hint.is_none() { few_values(cells()) } else { Vec::new() },
                hint,
                name,
                kind,
            }
        })
        .collect();

    let definition: Vec<String> = columns.iter().map(|c| format!("\"{}\" {}", c.alias, c.kind.sql())).collect();
    conn.execute_batch(&format!("CREATE TABLE \"{table}\" ({})", definition.join(", ")))?;

    let mut samples = Vec::new();
    let mut appender = conn.appender(&table)?;
    for row in &sheet.rows {
        if samples.len() < SAMPLE_ROWS {
            samples.push(row.iter().map(sample).collect());
        }
        appender.append_row(appender_params_from_iter(
            row.iter().zip(&columns).map(|(cell, column)| to_value(cell, column.kind)),
        ))?;
    }
    appender.flush()?;
    drop(appender);

    Ok(Table {
        name: sheet.name,
        alias: table,
        columns,
        row_count: sheet.rows.len(),
        total_row_removed: sheet.total_row_removed,
        samples,
    })
}

fn sample(cell: &Data) -> String {
    match excel::cell_text(cell) {
        Some(text) => text.replace(['\n', '\r', '|'], " ").chars().take(SAMPLE_CHARS).collect(),
        None => "NULL".into(),
    }
}

/// Các giá trị của một cột phân loại, theo thứ tự xuất hiện. Rỗng khi có quá nhiều, hoặc hầu như không lặp lại.
fn few_values<'a>(cells: impl Iterator<Item = &'a Data>) -> Vec<String> {
    let (mut values, mut filled): (Vec<String>, usize) = (Vec::new(), 0);
    for cell in cells.filter(|cell| !excel::is_blank(cell)) {
        filled += 1;
        // Hầu hết các ô lặp lại giá trị vừa gặp, nên so sánh trước khi tạo chuỗi mới.
        if matches!(cell, Data::String(text) if values.iter().any(|value| value == text)) {
            continue;
        }
        let Some(text) = excel::cell_text(cell).filter(|text| !values.contains(text)) else { continue };
        if values.len() == MAX_VALUES || text.contains(['\n', '\r']) {
            return Vec::new();
        }
        values.push(text);
    }
    let short = values.iter().map(|value| value.chars().count() + 4).sum::<usize>() <= MAX_VALUES_CHARS;
    if short && filled >= values.len() * 2 { values } else { Vec::new() }
}

fn infer<'a>(cells: impl Iterator<Item = &'a Data>) -> ColumnType {
    use ColumnType::*;
    let mut kind = None;
    for cell in cells.filter(|cell| !excel::is_blank(cell)) {
        let this = match cell {
            Data::Int(_) => Integer,
            Data::Float(value) if value.fract() == 0.0 && value.abs() < 9e15 => Integer,
            Data::Float(_) => Double,
            Data::Bool(_) => Boolean,
            _ => match excel::cell_datetime(cell) {
                Some(at) if at.time() == NaiveTime::MIN => Date,
                Some(_) => Timestamp,
                None => Text,
            },
        };
        kind = Some(match (kind, this) {
            (None, this) => this,
            (Some(previous), this) if previous == this => this,
            (Some(Integer | Double), Integer | Double) => Double,
            (Some(Date | Timestamp), Date | Timestamp) => Timestamp,
            _ => return Text,
        });
    }
    kind.unwrap_or(Text)
}

/// Gợi ý cách đọc các cột chữ thật ra chứa số hoặc ngày. Không tự ý sửa dữ liệu.
fn text_hint<'a>(cells: impl Iterator<Item = &'a Data>) -> Option<&'static str> {
    let (mut total, mut numbers, mut dates, mut real_dates) = (0, 0, 0, 0);
    for cell in cells {
        let Some(text) = excel::cell_text(cell) else { continue };
        total += 1;
        real_dates += usize::from(excel::cell_datetime(cell).is_some());
        numbers += usize::from(text.parse::<f64>().is_ok());
        dates += usize::from(NaiveDate::parse_from_str(&text, "%d/%m/%Y").is_ok());
    }
    if total == 0 {
        None
    } else if dates * 10 >= total * 9 {
        Some(DATE_HINT)
    } else if real_dates * 2 >= total {
        Some(MIXED_DATE_HINT)
    } else if numbers * 2 >= total {
        Some("lẫn số và chữ, khi tính toán dùng TRY_CAST({} AS DOUBLE)")
    } else {
        None
    }
}

fn to_value(cell: &Data, kind: ColumnType) -> Value {
    if excel::is_blank(cell) {
        return Value::Null;
    }
    let number = match cell {
        Data::Int(value) => Some(*value as f64),
        Data::Float(value) => Some(*value),
        _ => None,
    };
    let value = match kind {
        ColumnType::Integer => match cell {
            Data::Int(value) => Some(Value::BigInt(*value)),
            _ => number.map(|value| Value::BigInt(value as i64)),
        },
        ColumnType::Double => number.map(Value::Double),
        ColumnType::Boolean => match cell {
            Data::Bool(value) => Some(Value::Boolean(*value)),
            _ => None,
        },
        ColumnType::Date => excel::cell_datetime(cell)
            .map(|at| Value::Date32((at.date() - NaiveDate::default()).num_days() as i32)),
        ColumnType::Timestamp => excel::cell_datetime(cell)
            .map(|at| Value::Timestamp(TimeUnit::Microsecond, at.and_utc().timestamp_micros())),
        ColumnType::Text => excel::cell_text(cell).map(Value::Text),
    };
    value.unwrap_or(Value::Null)
}

/// Dùng chính parser của DuckDB: `json_serialize_sql` chỉ nhận câu SELECT.
fn parse(conn: &Connection, sql: &str) -> Result<serde_json::Value> {
    let json: String = conn
        .query_row("SELECT json_serialize_sql(?::VARCHAR)::VARCHAR", params![sql], |row| row.get(0))
        .map_err(|e| from_duckdb(&e.to_string()))?;
    let parsed: serde_json::Value =
        serde_json::from_str(&json).map_err(|e| AppError::new("sql_failed").detail(e))?;
    if parsed["error"] != serde_json::Value::Bool(false) {
        let message = parsed["error_message"].as_str().unwrap_or("SQL could not be parsed");
        return Err(AppError::new("sql_failed").detail(message));
    }
    Ok(parsed)
}

fn ensure_single_select(conn: &Connection, sql: &str) -> Result<serde_json::Value> {
    let parsed = parse(conn, sql)?;
    match parsed["statements"].as_array().map(Vec::len) {
        Some(1) => Ok(parsed),
        _ => Err(AppError::new("sql_failed").detail("Exactly one SELECT statement is allowed")),
    }
}

fn collect_table_names(node: &serde_json::Value, names: &mut HashSet<String>) {
    match node {
        serde_json::Value::Object(fields) => {
            if fields.get("type").is_some_and(|kind| kind == "BASE_TABLE") {
                names.extend(fields.get("table_name").and_then(|name| name.as_str()).map(str::to_lowercase));
            }
            fields.values().for_each(|value| collect_table_names(value, names));
        }
        serde_json::Value::Array(items) => items.iter().for_each(|item| collect_table_names(item, names)),
        _ => {}
    }
}

/// Trả lại tên cột gốc; cột tính toán không đặt tên thì gọi bằng ngôn ngữ của giao diện.
fn display_name(name: &str, titles: &HashMap<&str, &str>, language: Language) -> String {
    let lower = name.to_lowercase();
    if let Some(title) = titles.get(lower.as_str()) {
        return title.to_string();
    }
    if lower.starts_with("count_star(") || lower == "count(*)" {
        return language.pick("Số dòng", "Row count").into();
    }
    let labels = [
        ("sum", language.pick("Tổng", "Total")),
        ("avg", language.pick("Trung bình", "Average")),
        ("count", language.pick("Số lượng", "Count")),
        ("min", language.pick("Nhỏ nhất", "Lowest")),
        ("max", language.pick("Lớn nhất", "Highest")),
    ];
    for (function, label) in labels {
        let argument = lower.strip_prefix(function).and_then(|rest| rest.strip_prefix('(')?.strip_suffix(')'));
        if let Some(title) = argument.and_then(|a| titles.get(a.trim_matches('"'))) {
            return format!("{label} {title}");
        }
    }
    name.to_string()
}

pub fn column_format<'a>(name: &str, cells: impl Iterator<Item = &'a Cell>) -> ColumnFormat {
    let (mut fractional, mut inexact, mut largest, mut with_time) = (false, false, 0f64, false);
    let (mut numbers, mut dates) = (0, 0);
    for cell in cells {
        match cell {
            Cell::Null => {}
            Cell::Int(value) => {
                numbers += 1;
                largest = largest.max(value.abs() as f64);
            }
            Cell::Float(value) => {
                numbers += 1;
                largest = largest.max(value.abs());
                // Bỏ qua sai số cộng dồn kiểu 8184.000000001.
                fractional |= (value * 100.0).round() % 100.0 != 0.0;
                inexact |= value.fract() != 0.0;
            }
            Cell::DateTime(value) => {
                dates += 1;
                with_time |= value.time() != NaiveTime::MIN;
            }
            _ => return ColumnFormat::Plain,
        }
    }
    match (numbers > 0, dates > 0) {
        (false, true) if with_time => ColumnFormat::DateTime,
        (false, true) => ColumnFormat::Date,
        (true, false) if fractional => ColumnFormat::Decimal,
        // Không thêm dấu phân cách vào năm, mã số, số điện thoại...
        (true, false) if inexact || (largest >= 10_000.0 && !is_code(name)) => ColumnFormat::Integer,
        _ => ColumnFormat::Plain,
    }
}

fn is_code(name: &str) -> bool {
    let name = fold(name);
    let phrases = ["dien thoai", "so hoa don", "so hd", "so tai khoan", "so tk", "so chung tu", "so ct"];
    phrases.iter().any(|phrase| name.contains(phrase))
        || name.split(|c: char| !c.is_alphanumeric()).any(|word| {
            matches!(word, "id" | "ma" | "sku" | "stt" | "sdt" | "phone" | "code" | "nam" | "thang" | "quy" | "cccd" | "cmnd" | "mst"
                | "year" | "month" | "quarter" | "zip" | "tel")
        })
}

impl Cell {
    fn new(value: Value, language: Language) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Boolean(v) => Self::Bool(v),
            Value::TinyInt(v) => Self::Int(v.into()),
            Value::SmallInt(v) => Self::Int(v.into()),
            Value::Int(v) => Self::Int(v.into()),
            Value::BigInt(v) => Self::Int(v.into()),
            Value::HugeInt(v) => Self::Int(v),
            Value::UTinyInt(v) => Self::Int(v.into()),
            Value::USmallInt(v) => Self::Int(v.into()),
            Value::UInt(v) => Self::Int(v.into()),
            Value::UBigInt(v) => Self::Int(v.into()),
            Value::Float(v) => Self::float(v.into()),
            Value::Double(v) => Self::float(v),
            Value::Decimal(v) => v.to_string().parse().map_or(Self::Null, Self::float),
            Value::Text(v) => Self::Text(v),
            Value::Date32(days) => NaiveDate::default()
                .checked_add_signed(chrono::Duration::days(days.into()))
                .map_or(Self::Null, |date| Self::DateTime(date.and_time(NaiveTime::MIN))),
            Value::Timestamp(unit, v) => DateTime::from_timestamp_micros(unit.to_micros(v))
                .map_or(Self::Null, |at| Self::DateTime(at.naive_utc())),
            Value::Time64(unit, v) => {
                let seconds = unit.to_micros(v) / 1_000_000;
                Self::Text(format!("{:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60))
            }
            Value::Interval { months, days, nanos } => {
                let hours = nanos as f64 / 3.6e12;
                let units = language.pick(["tháng", "ngày", "giờ"], ["months", "days", "hours"]);
                let parts = [(months as f64, units[0]), (days as f64, units[1]), (hours, units[2])];
                let shown: Vec<_> =
                    parts.iter().filter(|(n, _)| *n != 0.0).map(|(n, unit)| format!("{n} {unit}")).collect();
                Self::Text(if shown.is_empty() { format!("0 {}", units[1]) } else { shown.join(" ") })
            }
            Value::Enum(v) => Self::Text(v),
            Value::List(items) | Value::Array(items) => {
                Self::Text(items.into_iter().map(|item| Self::new(item, language).plain()).collect::<Vec<_>>().join(", "))
            }
            other => Self::Text(format!("{other:?}")),
        }
    }

    /// NaN và vô cực (chia cho 0) không ghi được vào Excel.
    fn float(value: f64) -> Self {
        if value.is_finite() { Self::Float(value) } else { Self::Null }
    }

    pub fn plain(self) -> String {
        match self {
            Self::Null => String::new(),
            Self::Bool(v) => v.to_string(),
            Self::Int(v) => v.to_string(),
            Self::Float(v) => v.to_string(),
            Self::DateTime(v) => v.format("%d/%m/%Y").to_string(),
            Self::Text(v) => v,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(text: &str) -> Data {
        Data::String(text.into())
    }

    fn db() -> WorkbookDb {
        db_in(Language::Vi)
    }

    fn db_in(language: Language) -> WorkbookDb {
        let sheet = SheetData {
            name: "Bán hàng".into(),
            headers: ["Chi nhánh", "Doanh thu", "Order", "Ngày", "SĐT"].map(String::from).to_vec(),
            rows: vec![
                vec![s("Hà Nội"), Data::Float(1_500_000.0), Data::Int(1), s("31/12/2026"), Data::Float(912345678.0)],
                vec![s("Đà Nẵng "), Data::Float(2_000_000.0), Data::Int(2), s("01/11/2026"), Data::Empty],
                vec![s("hà nội"), Data::Empty, Data::Int(3), s("02/12/2026"), Data::Empty],
            ],
            total_row_removed: true,
        };
        let stamp = Stamp { modified: None, len: 0 };
        WorkbookDb::build(Path::new("x.xlsx"), stamp, vec![sheet], language).unwrap()
    }

    #[test]
    fn restores_original_column_names() {
        let db = db();
        let out = db.query("SELECT chi_nhanh, order_, sdt, sum(doanh_thu), count(*) FROM ban_hang GROUP BY ALL").unwrap();
        let names: Vec<_> = out.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Chi nhánh", "Order", "SĐT", "Tổng Doanh thu", "Số dòng"]);
        let english = db_in(Language::En).query("SELECT sum(doanh_thu), count(*) FROM ban_hang").unwrap();
        assert_eq!(english.columns[0].name, "Total Doanh thu");
        assert_eq!(english.columns[1].name, "Row count");
        assert_eq!(out.columns[2].format, ColumnFormat::Plain);
        assert_eq!(out.columns[3].format, ColumnFormat::Integer);
        // Số đứng làm nhóm thì là mã: không thêm dấu phân cách, kể cả trong bảng đưa cho AI.
        let codes = db.query("SELECT doanh_thu, count(*) FROM ban_hang WHERE doanh_thu >= 10000 GROUP BY 1").unwrap();
        assert_eq!(codes.columns[0].format, ColumnFormat::Plain);
    }

    #[test]
    fn matches_text_without_accents() {
        let db = db();
        let count = |filter: &str| db.query(&format!("SELECT * FROM ban_hang WHERE {filter}")).unwrap().rows.len();
        assert_eq!(count("bang(chi_nhanh, 'ha noi')"), 2);
        assert_eq!(count("chua(chi_nhanh, 'da nang')"), 1);
        assert_eq!(count("month(try_strptime(ngay, '%d/%m/%Y')) = 12"), 2);
    }

    #[test]
    fn schema_has_hints_and_samples_only() {
        let prompt = db().schema_prompt(true);
        assert!(prompt.contains("doanh_thu BIGINT -- \"Doanh thu\""), "{prompt}");
        assert!(prompt.contains("try_strptime(ngay, '%d/%m/%Y')"), "{prompt}");
        assert_eq!(prompt.matches("  | ").count(), 3);
        assert!(!db().schema_prompt(false).contains("Hà Nội"));
    }

    #[test]
    fn rejects_everything_but_one_select() {
        let db = db();
        for sql in [
            "DROP TABLE ban_hang",
            "SELECT 1; SELECT 2",
            "SELECT 1; DELETE FROM ban_hang",
            "COPY ban_hang TO '/tmp/asksheet_leak.csv'",
            "SET memory_limit='100GB'",
            "WITH x AS (SELECT 1) INSERT INTO ban_hang (order_) SELECT * FROM x",
        ] {
            assert_eq!(db.query(sql).unwrap_err().code, "sql_failed", "{sql}");
        }
        for sql in ["SELECT * FROM read_csv('/etc/passwd')", "SELECT * FROM '/etc/passwd'", "SELECT * FROM read_text('/etc/passwd')"] {
            assert!(db.query(sql).is_err(), "{sql}");
        }
        assert_eq!(db.query("SELECT * FROM ban_hang").unwrap().rows.len(), 3);
    }

    #[test]
    fn explains_wrong_column() {
        let error = db().query("SELECT loi_nhuan FROM ban_hang").unwrap_err();
        assert_eq!(error.code, "sql_column");
        assert_eq!(error.params["name"], "loi_nhuan");
    }

    #[test]
    fn interrupts_runaway_query() {
        let db = Arc::new(db());
        let handle = db.interrupt.clone();
        let worker = std::thread::spawn(move || db.query("SELECT sum(a.range * b.range) FROM range(10000000) a, range(1000000) b"));
        std::thread::sleep(std::time::Duration::from_millis(300));
        handle.interrupt();
        assert_eq!(worker.join().unwrap().unwrap_err().code, "cancelled");
    }

    #[test]
    fn ignores_floating_point_noise_when_formatting() {
        let format = |values: &[f64]| column_format("Tổng", values.iter().map(|v| Cell::Float(*v)).collect::<Vec<_>>().iter());
        assert_eq!(format(&[8184.000000001, 5394.0]), ColumnFormat::Integer);
        assert_eq!(format(&[8184.5, 5394.0]), ColumnFormat::Decimal);
        assert_eq!(format(&[12.0]), ColumnFormat::Plain);
    }

    #[test]
    fn reports_trimmed_sheets_only_when_used() {
        assert_eq!(db().trimmed_sheets("SELECT * FROM Ban_Hang"), ["Bán hàng"]);
        assert!(db().trimmed_sheets("SELECT * FROM ban_hang_2").is_empty());
        // Tên bảng nằm trong chuỗi hay tên cột thì không tính; nhiều câu và CTE thì vẫn tìm ra.
        assert!(db().trimmed_sheets("SELECT 'ban_hang' AS ban_hang").is_empty());
        let nested = "-- Tổng quan\nSELECT 1;\n\n-- Theo\nWITH x AS (SELECT * FROM ban_hang) SELECT * FROM x";
        assert_eq!(db().trimmed_sheets(nested), ["Bán hàng"]);
    }

    #[test]
    fn reads_dates_mixed_with_text() {
        let day = |n: f64| Data::DateTime(calamine::ExcelDateTime::new(n, calamine::ExcelDateTimeType::DateTime, false));
        let sheet = SheetData {
            name: "S".into(),
            headers: vec!["Ngày".into()],
            rows: vec![vec![day(46_023.0)], vec![day(46_054.0)], vec![s("Tổng")]],
            total_row_removed: false,
        };
        let stamp = Stamp { modified: None, len: 0 };
        let db = WorkbookDb::build(Path::new("x.xlsx"), stamp, vec![sheet], Language::Vi).unwrap();
        assert!(db.schema_prompt(false).contains("TRY_CAST(ngay AS DATE)"), "{}", db.schema_prompt(false));
        let column = &db.tables[0].columns[0];
        assert_eq!(column.role(), ColumnRole::Date);
        let sql = format!("SELECT count(*) FROM s WHERE month({}) = 1", column.date_sql());
        assert_eq!(db.query(&sql).unwrap().rows, [[Cell::Int(1)]]);
    }

    #[test]
    fn infers_types() {
        assert_eq!(infer([Data::Float(1.0), Data::Empty, Data::Float(2.5)].iter()), ColumnType::Double);
        assert_eq!(infer([Data::Float(1.0), s("N/A")].iter()), ColumnType::Text);
        assert_eq!(infer([Data::Empty, s(" ")].iter()), ColumnType::Text);
        assert_eq!(text_hint([Data::Float(1.0), s("N/A")].iter()), Some("lẫn số và chữ, khi tính toán dùng TRY_CAST({} AS DOUBLE)"));
    }
}
