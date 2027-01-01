//! Viết lại kết quả thành công thức Excel trỏ vào Sheet dữ liệu: SUMIFS/COUNTIFS khi dữ liệu nằm cùng file,
//! SUMPRODUCT khi dữ liệu ở file khác (SUMIFS báo #VALUE! lúc file đó đang đóng).
//! Mọi công thức đều được app tính thử theo cách Excel hiểu dữ liệu; lệch với số đã tính thì không dùng.

use std::collections::{BTreeSet, HashMap};

use calamine::Data;
use chrono::{Datelike, NaiveDate, NaiveDateTime};
use rust_xlsxwriter::utility::column_number_to_name;
use serde_json::Value;

use crate::{
    analysis::number,
    db::{Cell, Table, WorkbookDb},
    error::Result,
    excel::Located,
    report::{Grid, Key},
    spec::{arguments, column_name, is_constant, Call, Item, Measure, Spec},
    text::Language,
};

/// Quá mức này thì Excel tính lại rất lâu sau mỗi lần sửa.
const MAX_PRODUCT_WORK: usize = 150_000_000;
const MAX_SUMIFS_WORK: usize = 1_000_000_000;
const MAX_ROW_FORMULAS: usize = 200_000;
const MAX_LISTED: usize = 20;
/// Tiêu chí của SUMIFS dài hơn thì Excel báo lỗi.
const MAX_CRITERION: usize = 250;

/// Nội dung một ô đúng như Excel nhìn thấy.
#[derive(Debug, Clone, PartialEq)]
pub enum Seen {
    Empty,
    Number(f64),
    Text(String),
    Bool(bool),
}

impl Seen {
    fn of_cell(cell: &Cell) -> Self {
        match cell {
            Cell::Null => Self::Empty,
            Cell::Bool(value) => Self::Bool(*value),
            Cell::Int(value) if value.abs() > 1 << 53 => Self::Text(value.to_string()),
            Cell::Int(value) => Self::Number(*value as f64),
            Cell::Float(value) => Self::Number(*value),
            Cell::DateTime(at) => Self::Number(serial(*at)),
            Cell::Text(text) => Self::Text(text.clone()),
        }
    }

    /// `None` khi ô đang báo lỗi: công thức nào đụng tới cũng lỗi theo.
    fn of_data(data: &Data) -> Option<Self> {
        Some(match data {
            Data::Empty => Self::Empty,
            Data::String(text) if text.is_empty() => Self::Empty,
            Data::String(text) => Self::Text(text.clone()),
            Data::Int(value) => Self::Number(*value as f64),
            Data::Float(value) => Self::Number(*value),
            Data::DateTime(value) => Self::Number(value.as_f64()),
            Data::Bool(value) => Self::Bool(*value),
            _ => return None,
        })
    }

    /// Excel so sánh chữ không phân biệt hoa thường.
    fn key(&self) -> String {
        match self {
            Self::Empty => String::new(),
            Self::Number(value) => format!("n{value}"),
            Self::Text(text) => format!("t{}", text.to_lowercase()),
            Self::Bool(value) => format!("b{value}"),
        }
    }

    fn number(&self) -> Option<f64> {
        if let Self::Number(value) = self { Some(*value) } else { None }
    }
}

/// Số ngày Excel dùng để lưu ngày tháng.
pub fn serial(at: NaiveDateTime) -> f64 {
    let start = NaiveDate::from_ymd_opt(1899, 12, 30).unwrap_or_default().and_hms_opt(0, 0, 0).unwrap_or_default();
    (at - start).num_milliseconds() as f64 / 86_400_000.0
}

fn date_of(serial: f64) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(1899, 12, 30)?.checked_add_signed(chrono::Duration::days(serial.floor() as i64))
}

struct Column {
    letter: String,
    cells: Vec<Seen>,
    /// Cột lẫn số và chữ: so sánh bằng chữ.
    as_text: bool,
}

/// Sheet dữ liệu mà công thức trỏ tới.
pub struct Source {
    /// `'DATA'!` hoặc `'[1]DATA'!`.
    prefix: String,
    linked: bool,
    alias: String,
    /// Chỉ các cột đã được hỏi tới, theo thứ tự cột của bảng.
    columns: HashMap<usize, Column>,
    /// Số dòng trong Excel (từ 1) của từng dòng dữ liệu.
    rows: Vec<u32>,
}

impl Source {
    /// Sheet dữ liệu được chép sang file mới: tiêu đề ở dòng 1, mỗi dòng của bảng một dòng.
    pub fn copied(db: &WorkbookDb, table: &Table, name: &str) -> Result<Self> {
        let output = db.query(&format!("SELECT * FROM \"{}\"", table.alias))?;
        let columns = (0..table.columns.len()).map(|c| {
            let cells = output.rows.iter().map(|row| Seen::of_cell(&row[c])).collect();
            (c, Column { letter: letter(c), cells, as_text: false })
        });
        let rows = (0..output.rows.len() as u32).map(|r| r + 2).collect();
        Ok(Self { prefix: prefix(name, false), linked: false, alias: table.alias.clone(), columns: columns.collect(), rows })
    }

    /// Sheet trong file gốc. `None` khi dữ liệu Excel nhìn thấy khác với dữ liệu app đã tính.
    pub fn linked(db: &WorkbookDb, table: &Table, located: &Located) -> Result<Option<Self>> {
        let output = db.query(&format!("SELECT * FROM \"{}\"", table.alias))?;
        let sheet = &located.sheet;
        if sheet.rows.len() != output.rows.len() || sheet.headers.len() != table.columns.len() {
            return Ok(None);
        }
        let mut columns = HashMap::new();
        for c in 0..table.columns.len() {
            let raw = sheet.rows.iter().map(|row| Seen::of_data(&row[c])).collect::<Option<Vec<_>>>();
            // Cột có ô lỗi hay khoảng trắng thừa thì chỉ riêng cột đó không dùng được.
            let Some(mut cells) = raw else { continue };
            let known = || output.rows.iter().map(|row| Seen::of_cell(&row[c]));
            let as_text = cells.iter().zip(known()).any(|(raw, known)| matches!((raw, known), (Seen::Number(_), Seen::Text(_))));
            if as_text {
                for cell in &mut cells {
                    if let Seen::Number(value) = cell {
                        *cell = Seen::Text(value.to_string());
                    }
                }
            }
            if cells.iter().zip(known()).all(|(raw, known)| *raw == known) {
                columns.insert(c, Column { letter: letter(located.columns[c]), cells, as_text });
            }
        }
        let rows = located.rows.iter().map(|row| row + 1).collect();
        Ok(Some(Self { prefix: prefix(&sheet.name, true), linked: true, alias: table.alias.clone(), columns, rows }))
    }

    fn column(&self, db: &WorkbookDb, ast: &Value) -> Option<usize> {
        let name = column_name(ast)?;
        let at = db.table(&self.alias)?.columns.iter().position(|column| column.alias == name)?;
        self.columns.contains_key(&at).then_some(at)
    }

    fn range(&self, column: usize) -> String {
        let (first, last) = (self.rows.iter().min().unwrap_or(&2), self.rows.iter().max().unwrap_or(&2));
        let letter = &self.columns[&column].letter;
        format!("{}${letter}${first}:${letter}${last}", self.prefix)
    }

    /// Giữa vùng dữ liệu có dòng mà app đã bỏ (dòng trống, dòng tổng) thì vùng của công thức phải không dính dòng có số.
    fn is_solid(&self) -> bool {
        self.rows.windows(2).all(|pair| pair[1] == pair[0] + 1)
    }

    /// Dữ liệu của các cột đã dùng, để file liên kết vẫn tính được khi file gốc đang đóng.
    pub fn cached(&self, used: &BTreeSet<usize>, rows: Option<&BTreeSet<usize>>) -> Vec<(u32, Vec<(String, Seen)>)> {
        let mut used: Vec<_> = used.iter().filter_map(|c| self.columns.get(c)).collect();
        used.sort_by_key(|column| (column.letter.len(), column.letter.clone()));
        let wanted = (0..self.rows.len()).filter(|r| rows.is_none_or(|rows| rows.contains(r)));
        wanted.map(|r| (self.rows[r], used.iter().map(|c| (c.letter.clone(), c.cells[r].clone())).collect())).collect()
    }
}

fn letter(column: usize) -> String {
    column_number_to_name(column as u16)
}

fn prefix(sheet: &str, linked: bool) -> String {
    format!("'{}{}'!", if linked { "[1]" } else { "" }, sheet.replace('\'', "''"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Operator {
    Equal,
    NotEqual,
    Greater,
    GreaterOrEqual,
    Less,
    LessOrEqual,
}

impl Operator {
    fn read(kind: &str) -> Option<Self> {
        Some(match kind {
            "COMPARE_EQUAL" => Self::Equal,
            "COMPARE_NOTEQUAL" => Self::NotEqual,
            "COMPARE_GREATERTHAN" => Self::Greater,
            "COMPARE_GREATERTHANOREQUALTO" => Self::GreaterOrEqual,
            "COMPARE_LESSTHAN" => Self::Less,
            "COMPARE_LESSTHANOREQUALTO" => Self::LessOrEqual,
            _ => return None,
        })
    }

    fn excel(self) -> &'static str {
        match self {
            Self::Equal => "=",
            Self::NotEqual => "<>",
            Self::Greater => ">",
            Self::GreaterOrEqual => ">=",
            Self::Less => "<",
            Self::LessOrEqual => "<=",
        }
    }

    fn shown(self) -> &'static str {
        match self {
            Self::NotEqual => "≠",
            Self::GreaterOrEqual => "≥",
            Self::LessOrEqual => "≤",
            other => other.excel(),
        }
    }

    fn holds(self, left: f64, right: f64) -> bool {
        match self {
            Self::Equal => left == right,
            Self::NotEqual => left != right,
            Self::Greater => left > right,
            Self::GreaterOrEqual => left >= right,
            Self::Less => left < right,
            Self::LessOrEqual => left <= right,
        }
    }
}

/// Phần của ngày dùng để chia nhóm hoặc lọc.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Whole,
    Month,
    Year,
    /// Tháng kèm năm, tên nhóm dạng "2026-12".
    YearMonth,
    /// Tháng kèm năm, tên nhóm dạng "12/2026".
    MonthYear,
    /// Ngày đầu tháng.
    MonthStart,
}

impl Part {
    fn of(self, cell: &Seen) -> Option<Seen> {
        if self == Self::Whole || *cell == Seen::Empty {
            return Some(cell.clone());
        }
        let date = date_of(cell.number()?)?;
        Some(match self {
            Self::Whole => cell.clone(),
            Self::Month => Seen::Number(date.month().into()),
            Self::Year => Seen::Number(date.year().into()),
            Self::YearMonth => Seen::Text(date.format("%Y-%m").to_string()),
            Self::MonthYear => Seen::Text(date.format("%m/%Y").to_string()),
            Self::MonthStart => Seen::Number(serial(date.with_day(1)?.and_hms_opt(0, 0, 0)?)),
        })
    }
}

#[derive(Debug, Clone)]
struct Group {
    column: usize,
    part: Part,
    /// Chữ app đặt cho nhóm chưa điền, vd "(Trống)".
    blank: Option<String>,
}

/// Thứ được cộng: một cột, hoặc phép tính giữa các cột trên từng dòng, vd giá bán - giá vốn.
#[derive(Debug, Clone)]
enum Amount {
    Column(usize),
    Number(f64),
    Pair(char, Box<Amount>, Box<Amount>),
}

impl Amount {
    fn read(db: &WorkbookDb, source: &Source, ast: &Value) -> Option<Self> {
        if let Some(column) = source.column(db, ast) {
            return Some(Self::Column(column));
        }
        if is_constant(ast) {
            return Some(Self::Number(number(&constant(ast, false)?)?));
        }
        let sign = ast["function_name"].as_str().filter(|name| ["+", "-", "*", "/"].contains(name))?;
        let [left, right] = arguments(ast)[..] else { return None };
        Some(Self::Pair(sign.chars().next()?, Self::read(db, source, left)?.into(), Self::read(db, source, right)?.into()))
    }

    /// Excel báo lỗi cả công thức khi có một ô chữ hoặc một phép chia cho 0, kể cả ở dòng bị lọc bỏ.
    fn works(&self, source: &Source) -> bool {
        let columns = self.columns();
        let Self::Pair(..) = self else { return matches!(self, Self::Column(_)) };
        let numeric = |c: &usize| {
            let column = &source.columns[c];
            !column.as_text && column.cells.iter().all(|cell| matches!(cell, Seen::Empty | Seen::Number(_)))
        };
        !columns.is_empty() && columns.iter().all(numeric) && (0..source.rows.len()).all(|r| self.value(source, r).is_finite())
    }

    fn columns(&self) -> BTreeSet<usize> {
        match self {
            Self::Column(column) => [*column].into(),
            Self::Number(_) => BTreeSet::new(),
            Self::Pair(_, left, right) => &left.columns() | &right.columns(),
        }
    }

    /// Giá trị ở dòng `r`; ô trống tính là 0 như Excel.
    fn value(&self, source: &Source, r: usize) -> f64 {
        match self {
            Self::Column(column) => source.columns[column].cells[r].number().unwrap_or_default(),
            Self::Number(value) => *value,
            Self::Pair(sign, left, right) => {
                let (left, right) = (left.value(source, r), right.value(source, r));
                match sign {
                    '+' => left + right,
                    '-' => left - right,
                    '*' => left * right,
                    _ => left / right,
                }
            }
        }
    }

    fn excel(&self, source: &Source) -> String {
        match self {
            Self::Column(column) => source.range(*column),
            Self::Number(value) => value.to_string(),
            Self::Pair(sign, left, right) => format!("({}{sign}{})", left.excel(source), right.excel(source)),
        }
    }

    /// Các cột chỉ cộng hoặc trừ nhau: cộng riêng từng cột bằng SUMIFS dễ đọc và nhanh hơn. `true` là trừ.
    fn terms(&self, minus: bool) -> Option<Vec<(bool, usize)>> {
        match self {
            Self::Column(column) => Some(vec![(minus, *column)]),
            Self::Pair(sign @ ('+' | '-'), left, right) => {
                let mut terms = left.terms(minus)?;
                terms.extend(right.terms(minus != (*sign == '-'))?);
                Some(terms)
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
enum Test {
    Compare { column: usize, part: Part, operator: Operator, value: Cell },
    OneOf { column: usize, values: Vec<Cell> },
    Blank(usize),
    Filled(usize),
}

/// Một dòng điều kiện ghi phía trên bảng. `editable`: công thức đọc ô này, người dùng sửa là bảng tính lại.
#[derive(Debug, Clone)]
pub struct Input {
    pub label: String,
    pub value: Cell,
    pub editable: bool,
}

/// Cách viết công thức cho một bảng; chưa biết bảng nằm ở đâu trong Sheet.
pub struct Formulas<'a> {
    source: &'a Source,
    grid: &'a Grid,
    groups: Vec<Group>,
    tests: Vec<Test>,
    measures: Vec<Option<(Measure, Option<Amount>)>>,
    pub inputs: Vec<Input>,
    /// Các cột dữ liệu mà công thức đọc.
    pub used: BTreeSet<usize>,
    /// Dùng được SUMIFS/COUNTIFS.
    plain: bool,
}

/// `None` khi có phép tính không viết được bằng công thức, hoặc công thức ra số khác với số đã tính.
pub fn prepare<'a>(db: &WorkbookDb, grid: &'a Grid, source: &'a Source) -> Result<Option<Formulas<'a>>> {
    if grid.spec.table != source.alias || !source.is_solid() {
        return Ok(None);
    }
    let mut groups = Vec::new();
    for ast in &grid.groups {
        let Some(group) = read_group(db, source, ast) else { return Ok(None) };
        groups.push(group);
    }
    let mut tests = Vec::new();
    if let Some(filter) = grid.spec.filter() {
        let parts: Vec<&Value> = match filter["type"] == "CONJUNCTION_AND" {
            true => filter["children"].as_array().map(|list| list.iter().collect()).unwrap_or_default(),
            false => vec![filter],
        };
        for part in parts {
            let Some(found) = read_tests(db, source, &grid.spec, part)? else { return Ok(None) };
            tests.extend(found);
        }
    }
    let measures: Vec<_> = grid.slots.iter().map(|slot| {
        let measure = slot.as_ref()?.measure.clone()?;
        let amount = match &measure.argument {
            Some(ast) => Some(Amount::read(db, source, ast).filter(|amount| amount.works(source))?),
            None => None,
        };
        let fits = match measure.call {
            Call::Sum | Call::Rows | Call::Average => true,
            Call::Count => !matches!(amount, Some(Amount::Pair(..))),
            _ => false,
        };
        fits.then_some((measure, amount))
    }).collect();
    if measures.iter().all(Option::is_none) {
        return Ok(None);
    }
    let table = db.table(&source.alias);
    let title = |column: usize| table.map(|t| t.columns[column].name.clone()).unwrap_or_default();
    let inputs = tests.iter().map(|test| describe(test, title, db.language)).collect();
    let tested = tests.iter().map(|test| match test {
        Test::Compare { column, .. } | Test::OneOf { column, .. } | Test::Blank(column) | Test::Filled(column) => *column,
    });
    let used = tested.chain(groups.iter().map(|g| g.column)).chain(measures.iter().flatten().filter_map(|(_, a)| a.as_ref()).flat_map(Amount::columns)).collect();
    let mut formulas = Formulas { source, grid, groups, tests, measures, inputs, used, plain: false };
    formulas.plain = !source.linked && formulas.fits_sumifs();
    let short = formulas.measures.iter().flatten().filter(|(_, amount)| formulas.is_short(amount.as_ref())).count();
    let long = formulas.measures.iter().flatten().count() - short;
    let reads = grid.rows.len() * source.rows.len();
    let fast = reads * short <= MAX_SUMIFS_WORK
        && reads * long * (1 + formulas.tests.len() + formulas.groups.len()) <= MAX_PRODUCT_WORK;
    Ok((fast && formulas.agrees()).then_some(formulas))
}

fn read_group(db: &WorkbookDb, source: &Source, ast: &Value) -> Option<Group> {
    if let Some(column) = source.column(db, ast) {
        return Some(Group { column, part: Part::Whole, blank: None });
    }
    if ast["type"] == "OPERATOR_COALESCE" {
        let [inner, blank] = &ast["children"].as_array()?[..] else { return None };
        let blank = blank["literal"]["text"].as_str().filter(|_| is_constant(blank))?.to_string();
        return Some(Group { blank: Some(blank), ..read_group(db, source, inner)? });
    }
    let (part, column) = read_part(db, source, ast)?;
    Some(Group { column, part, blank: None })
}

fn read_part(db: &WorkbookDb, source: &Source, ast: &Value) -> Option<(Part, usize)> {
    let text = |value: &Value| value["literal"]["text"].as_str().map(str::to_lowercase);
    let arguments = arguments(ast);
    let (part, inner) = match (ast["function_name"].as_str()?, &arguments[..]) {
        ("month", [inner]) => (Part::Month, *inner),
        ("year", [inner]) => (Part::Year, *inner),
        ("strftime", [inner, pattern]) => match text(pattern)?.as_str() {
            "%y-%m" if pattern["literal"]["text"] == "%Y-%m" => (Part::YearMonth, *inner),
            "%m/%y" if pattern["literal"]["text"] == "%m/%Y" => (Part::MonthYear, *inner),
            _ => return None,
        },
        ("date_trunc", [unit, inner]) if text(unit)? == "month" => (Part::MonthStart, *inner),
        ("date_part" | "datepart", [unit, inner]) => match text(unit)?.as_str() {
            "month" => (Part::Month, *inner),
            "year" => (Part::Year, *inner),
            _ => return None,
        },
        _ => return None,
    };
    let column = source.column(db, inner)?;
    // MONTH() của ô chữ là lỗi, nên cả cột phải là ngày.
    source.columns[&column].cells.iter().all(|cell| matches!(cell, Seen::Empty | Seen::Number(_))).then_some((part, column))
}

/// Giá trị cố định trong câu SQL, đổi sang kiểu của cột.
fn constant(ast: &Value, is_date: bool) -> Option<Cell> {
    let inner = if ast["class"] == "CAST" { &ast["child"] } else { ast };
    let text = inner["literal"]["text"].as_str().filter(|_| is_constant(inner))?;
    if inner["literal"]["kind"] != "STRING" {
        return text.parse().map(Cell::Int).ok().or_else(|| text.parse().map(Cell::Float).ok());
    }
    if !is_date {
        return (ast["class"] != "CAST").then(|| Cell::Text(text.into()));
    }
    let day = NaiveDate::parse_from_str(text, "%Y-%m-%d").ok().and_then(|day| day.and_hms_opt(0, 0, 0));
    day.or_else(|| text.parse().ok()).or_else(|| NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S").ok()).map(Cell::DateTime)
}

fn read_tests(db: &WorkbookDb, source: &Source, spec: &Spec, ast: &Value) -> Result<Option<Vec<Test>>> {
    let is_date = |column: usize| db.table(&source.alias).is_some_and(|t| t.columns[column].is_date());
    let place = |side: &Value| match source.column(db, side) {
        Some(column) => Some((Part::Whole, column)),
        None => read_part(db, source, side).filter(|(part, _)| matches!(part, Part::Month | Part::Year)),
    };
    let compare = |side: &Value, operator: Operator, value: &Value| {
        let (part, column) = place(side)?;
        let value = constant(value, part == Part::Whole && is_date(column))?;
        let known = &source.columns[&column].cells;
        // So lớn bé chỉ có nghĩa với số; so bằng thì hai bên phải cùng kiểu.
        let alike = match value {
            Cell::Text(_) => matches!(operator, Operator::Equal | Operator::NotEqual) && !known.iter().any(|c| matches!(c, Seen::Number(_) | Seen::Bool(_))),
            _ => !known.iter().any(|c| matches!(c, Seen::Text(_) | Seen::Bool(_))),
        };
        alike.then_some(Test::Compare { column, part, operator, value })
    };
    if let Some(operator) = ast["type"].as_str().and_then(Operator::read) {
        if let Some(test) = compare(&ast["left"], operator, &ast["right"]) {
            return Ok(Some(vec![test]));
        }
    }
    if ast["type"] == "COMPARE_BETWEEN" {
        let bounds = [(Operator::GreaterOrEqual, "lower"), (Operator::LessOrEqual, "upper")];
        if let Some(tests) = bounds.iter().map(|(operator, side)| compare(&ast["input"], *operator, &ast[*side])).collect() {
            return Ok(Some(tests));
        }
    }
    for (kind, test) in [("OPERATOR_IS_NULL", Test::Blank as fn(usize) -> Test), ("OPERATOR_IS_NOT_NULL", Test::Filled)] {
        if ast["type"] == kind {
            return Ok(source.column(db, &ast["children"][0]).map(|column| vec![test(column)]));
        }
    }
    // Điều kiện khác trên một cột (có chứa, LIKE, IN, OR...): hỏi DuckDB những giá trị nào thoả rồi liệt kê ra.
    let mut names = BTreeSet::new();
    collect_columns(ast, &mut names);
    let (1, Some(name)) = (names.len(), names.first()) else { return Ok(None) };
    let Some(at) = db.table(&source.alias).and_then(|t| t.columns.iter().position(|c| c.alias == *name)) else { return Ok(None) };
    if !source.columns.contains_key(&at) {
        return Ok(None);
    }
    let mut narrowed = spec.clone();
    narrowed.set_filter(ast.clone());
    let found = db.query(&narrowed.over_filtered(db, &format!("DISTINCT \"{name}\""))?)?.rows;
    let mut values: Vec<Cell> = found.into_iter().map(|mut row| row.remove(0)).collect();
    if values.is_empty() || values.len() > MAX_LISTED || values.iter().any(|v| matches!(v, Cell::Null | Cell::Bool(_))) {
        return Ok(None);
    }
    values.sort_by_key(|value| value.clone().plain());
    Ok(Some(vec![match &values[..] {
        [_] => Test::Compare { column: at, part: Part::Whole, operator: Operator::Equal, value: values.remove(0) },
        _ => Test::OneOf { column: at, values },
    }]))
}

fn collect_columns(ast: &Value, names: &mut BTreeSet<String>) {
    names.extend(column_name(ast));
    match ast {
        Value::Object(fields) => fields.values().for_each(|value| collect_columns(value, names)),
        Value::Array(items) => items.iter().for_each(|value| collect_columns(value, names)),
        _ => {}
    }
}

fn describe(test: &Test, title: impl Fn(usize) -> String, language: Language) -> Input {
    let note = |label: String, value: String| Input { label, value: Cell::Text(value), editable: false };
    match test {
        Test::Compare { column, part, operator, value } => {
            let part = match part {
                Part::Month => language.pick("Tháng của ", "Month of "),
                Part::Year => language.pick("Năm của ", "Year of "),
                _ => "",
            };
            Input { label: format!("{part}{} {}", title(*column), operator.shown()), value: value.clone(), editable: true }
        }
        Test::OneOf { column, values } => {
            let values: Vec<_> = values.iter().map(|value| value.clone().plain()).collect();
            note(format!("{} {}", title(*column), language.pick("là một trong", "is one of")), values.join("; "))
        }
        Test::Blank(column) => note(title(*column), language.pick("chưa điền", "is blank").into()),
        Test::Filled(column) => note(title(*column), language.pick("đã điền", "is filled in").into()),
    }
}

/// SUMIFS hiểu `*`, `?`, `~` là ký tự đại diện và coi chữ trông giống số hay ngày là số.
fn is_safe_criterion(value: &Cell) -> bool {
    match value {
        Cell::Text(text) => {
            let odd = text.contains(['*', '?', '~']) || text.chars().count() > MAX_CRITERION;
            let numeric = text.starts_with(|c: char| c.is_ascii_digit() || "+-.,$".contains(c))
                && text.chars().all(|c| c.is_ascii_digit() || " +-.,:/%$eE".contains(c));
            let logical = ["true", "false"].contains(&text.to_lowercase().as_str());
            !(odd || numeric || logical)
        }
        // Ghép số vào tiêu chí thì chỉ còn 15 chữ số.
        Cell::Float(value) => format!("{value:.14e}").parse() == Ok(*value),
        Cell::Bool(_) => false,
        _ => true,
    }
}

impl Formulas<'_> {
    fn fits_sumifs(&self) -> bool {
        let tests = self.tests.iter().all(|test| match test {
            Test::Compare { part: Part::Whole, value, .. } => is_safe_criterion(value),
            Test::Compare { .. } | Test::OneOf { .. } => false,
            Test::Blank(_) | Test::Filled(_) => true,
        });
        let keys = self.grid.rows.iter().flatten().chain(self.grid.slots.iter().flatten().filter_map(|slot| slot.key.as_ref()));
        let mut keys = keys.filter(|key| !self.is_blank(key));
        tests && keys.all(|key| match self.groups[key.group].part {
            Part::Whole => is_safe_criterion(&key.value),
            Part::YearMonth | Part::MonthYear | Part::MonthStart => true,
            Part::Month | Part::Year => false,
        })
    }

    /// Ô này viết được bằng SUMIFS. Cộng riêng từng cột chỉ đúng khi không có ô trống, vì DuckDB bỏ cả dòng đó.
    fn is_short(&self, amount: Option<&Amount>) -> bool {
        self.plain
            && match amount {
                Some(amount @ Amount::Pair(..)) => {
                    let full = |column: &usize| self.source.columns[column].cells.iter().all(|cell| *cell != Seen::Empty);
                    amount.terms(false).is_some() && amount.columns().iter().all(full)
                }
                _ => true,
            }
    }

    fn is_blank(&self, key: &Key) -> bool {
        key.value == Cell::Null || matches!((&key.value, &self.groups[key.group].blank), (Cell::Text(text), Some(blank)) if text == blank)
    }

    /// Tính thử mọi ô theo cách Excel sẽ tính, rồi so với số DuckDB đã tính.
    fn agrees(&self) -> bool {
        let rows = self.source.rows.len();
        let cells = |column: usize| &self.source.columns[&column].cells;
        let passes = |r: usize| {
            self.tests.iter().all(|test| match test {
                Test::Blank(column) => cells(*column)[r] == Seen::Empty,
                Test::Filled(column) => cells(*column)[r] != Seen::Empty,
                Test::OneOf { column, values } => values.iter().any(|v| Seen::of_cell(v).key() == cells(*column)[r].key()),
                Test::Compare { column, part, operator, value } => {
                    let Some(cell) = part.of(&cells(*column)[r]).filter(|cell| *cell != Seen::Empty) else { return false };
                    match (cell.number(), Seen::of_cell(value).number()) {
                        (Some(left), Some(right)) => operator.holds(left, right),
                        _ => (cell.key() == Seen::of_cell(value).key()) == (*operator == Operator::Equal),
                    }
                }
            })
        };
        let wanted = |keys: &[&Key]| {
            let mut wanted: Vec<Option<String>> = vec![None; self.groups.len()];
            for key in keys {
                let value = if self.is_blank(key) { Seen::Empty } else { Seen::of_cell(&key.value) };
                wanted[key.group] = Some(value.key());
            }
            wanted
        };
        let mut places: HashMap<Vec<Option<String>>, Vec<(usize, usize)>> = HashMap::new();
        for (r, keys) in self.grid.rows.iter().enumerate() {
            for (c, slot) in self.grid.slots.iter().enumerate() {
                if let (Some(slot), Some(_)) = (slot, &self.measures[c]) {
                    let keys: Vec<&Key> = keys.iter().chain(&slot.key).collect();
                    places.entry(wanted(&keys)).or_default().push((r, c));
                }
            }
        }
        let masks: Vec<Vec<bool>> = {
            let mut masks: Vec<Vec<bool>> = places.keys().map(|keys| keys.iter().map(Option::is_some).collect()).collect();
            masks.sort();
            masks.dedup();
            masks
        };
        // (tổng, số dòng, số ô có số, số ô đã điền) của từng ô trong bảng.
        let mut sums: HashMap<(usize, usize), (f64, usize, usize, usize)> = HashMap::new();
        for r in (0..rows).filter(|r| passes(*r)) {
            let Some(keys) = self.groups.iter().map(|g| Some(g.part.of(&cells(g.column)[r])?.key())).collect::<Option<Vec<_>>>() else {
                return false;
            };
            for mask in &masks {
                let id: Vec<_> = keys.iter().zip(mask).map(|(key, on)| on.then(|| key.clone())).collect();
                for place in places.get(&id).into_iter().flatten() {
                    let sum = sums.entry(*place).or_default();
                    sum.1 += 1;
                    match &self.measures[place.1] {
                        Some((_, Some(Amount::Column(column)))) => {
                            let cell = &cells(*column)[r];
                            sum.0 += cell.number().unwrap_or_default();
                            sum.2 += usize::from(cell.number().is_some());
                            sum.3 += usize::from(*cell != Seen::Empty);
                        }
                        // Dòng thiếu một trong các số thì bỏ qua, như DuckDB.
                        Some((_, Some(amount))) if amount.columns().iter().all(|c| cells(*c)[r] != Seen::Empty) => {
                            sum.0 += amount.value(self.source, r);
                            sum.2 += 1;
                        }
                        _ => {}
                    }
                }
            }
        }
        places.values().flatten().all(|&(r, c)| {
            let (sum, count, numbers, filled) = sums.get(&(r, c)).copied().unwrap_or_default();
            let expected = number(&self.grid.output.rows[r][c]).unwrap_or_default();
            let Some((measure, _)) = &self.measures[c] else { return true };
            let found = match measure.call {
                Call::Rows => count as f64,
                Call::Count => filled as f64,
                Call::Average if numbers == 0 => 0.0,
                Call::Average => sum / numbers as f64,
                _ => sum,
            };
            (found - expected).abs() <= 1e-6 * expected.abs().max(1.0)
        })
    }

    /// Công thức của ô `(dòng, cột)` trong bảng, khi góc trên bên trái của bảng ở `at` và các điều kiện bắt đầu ở `inputs`.
    pub fn cell(&self, r: usize, c: usize, at: (u32, u16), inputs: (u32, u16)) -> Option<String> {
        let (measure, amount) = self.measures[c].as_ref()?;
        let amount = amount.as_ref();
        let slot = self.grid.slots[c].as_ref()?;
        let keys: Vec<(&Key, String)> = self.grid.rows[r].iter().chain(&slot.key).map(|key| {
            let (row, col) = (at.0 + key.at.0 as u32 + 1, letter(at.1 as usize + key.at.1));
            // Cố định cột của tên nhóm và dòng của tiêu đề, để người dùng kéo công thức sang ô khác vẫn đúng.
            let place = match key.at.0 {
                0 => format!("{col}${row}"),
                own if own == r + 1 => format!("${col}{row}"),
                _ => format!("${col}${row}"),
            };
            (key, place)
        }).collect();
        let input = |i: usize| format!("${}${}", letter(inputs.1 as usize), inputs.0 as usize + i + 1);
        Some(if self.is_short(amount) { self.sumifs(measure, amount, &keys, input) } else { self.sumproduct(measure, amount, &keys, input) })
    }

    fn sumifs(&self, measure: &Measure, amount: Option<&Amount>, keys: &[(&Key, String)], input: impl Fn(usize) -> String) -> String {
        let mut criteria: Vec<(usize, String)> = Vec::new();
        for (i, test) in self.tests.iter().enumerate() {
            match test {
                Test::Compare { column, operator, .. } => {
                    criteria.push((*column, format!("\"{}\"&{}", operator.excel(), input(i))));
                    if *operator == Operator::NotEqual {
                        criteria.push((*column, "\"<>\"".into()));
                    }
                }
                Test::Blank(column) => criteria.push((*column, "\"=\"".into())),
                Test::Filled(column) => criteria.push((*column, "\"<>\"".into())),
                Test::OneOf { .. } => {}
            }
        }
        for (key, place) in keys {
            let group = &self.groups[key.group];
            let start = match group.part {
                _ if self.is_blank(key) => {
                    criteria.push((group.column, "\"=\"".into()));
                    continue;
                }
                Part::YearMonth => format!("DATE(LEFT({place},4),RIGHT({place},2),1)"),
                Part::MonthYear => format!("DATE(RIGHT({place},4),LEFT({place},2),1)"),
                Part::MonthStart => place.clone(),
                _ => {
                    criteria.push((group.column, format!("\"=\"&{place}")));
                    continue;
                }
            };
            criteria.push((group.column, format!("\">=\"&{start}")));
            criteria.push((group.column, format!("\"<\"&EDATE({start},1)")));
        }
        let terms = amount.and_then(|amount| amount.terms(false)).unwrap_or_default();
        if measure.call == Call::Count {
            criteria.extend(terms.iter().map(|(_, column)| (*column, "\"<>\"".into())));
        }
        let list: Vec<_> = criteria.iter().map(|(column, test)| format!("{},{test}", self.source.range(*column))).collect();
        let list = list.join(",");
        // "giá bán - giá vốn" → SUMIFS(giá bán)-SUMIFS(giá vốn)
        let join = |name: &str| {
            let each = terms.iter().enumerate().map(|(i, (minus, column))| {
                let sign = if *minus { "-" } else if i > 0 { "+" } else { "" };
                let range = self.source.range(*column);
                if list.is_empty() { format!("{sign}{name}({range})") } else { format!("{sign}{name}IFS({range},{list})") }
            });
            each.collect::<String>()
        };
        match measure.call {
            Call::Sum => join("SUM"),
            Call::Average => format!("IFERROR({},\"\")", join("AVERAGE")),
            _ if list.is_empty() => format!("ROWS({})", self.any_range()),
            _ => format!("COUNTIFS({list})"),
        }
    }

    fn any_range(&self) -> String {
        let column = self.used.first().or_else(|| self.source.columns.keys().min()).copied().unwrap_or_default();
        self.source.range(column)
    }

    fn sumproduct(&self, measure: &Measure, amount: Option<&Amount>, keys: &[(&Key, String)], input: impl Fn(usize) -> String) -> String {
        let range = |column: usize| self.source.range(column);
        let text = |column: usize| if self.source.columns[&column].as_text { format!("{}&\"\"", range(column)) } else { range(column) };
        let dated = |column: usize, part: Part, test: &str| match part {
            Part::Month => format!("({r}<>\"\")*(MONTH({r}){test})", r = range(column)),
            Part::Year => format!("({r}<>\"\")*(YEAR({r}){test})", r = range(column)),
            _ => format!("ISNUMBER({r})*({r}{test})", r = range(column)),
        };
        let mut factors: Vec<String> = Vec::new();
        for (i, test) in self.tests.iter().enumerate() {
            factors.push(match test {
                Test::Compare { column, operator, value: Cell::Text(_), .. } => {
                    let same = format!("({}{}{})", text(*column), operator.excel(), input(i));
                    if *operator == Operator::NotEqual { format!("({}<>\"\")*{same}", range(*column)) } else { same }
                }
                Test::Compare { column, part, operator, .. } => dated(*column, *part, &format!("{}{}", operator.excel(), input(i))),
                Test::OneOf { column, values } => {
                    let each = values.iter().map(|value| match Seen::of_cell(value) {
                        Seen::Number(value) => format!("({}={value})", range(*column)),
                        _ => format!("({}=\"{}\")", text(*column), value.clone().plain().replace('"', "\"\"")),
                    });
                    format!("({})", each.collect::<Vec<_>>().join("+"))
                }
                Test::Blank(column) => format!("({}=\"\")", range(*column)),
                Test::Filled(column) => format!("({}<>\"\")", range(*column)),
            });
        }
        for (key, place) in keys {
            let group = &self.groups[key.group];
            let r = range(group.column);
            factors.push(match group.part {
                _ if self.is_blank(key) => format!("({r}=\"\")"),
                Part::Whole if matches!(key.value, Cell::Text(_)) => format!("({}={place})", text(group.column)),
                Part::YearMonth => format!("({r}<>\"\")*(YEAR({r})=VALUE(LEFT({place},4)))*(MONTH({r})=VALUE(RIGHT({place},2)))"),
                Part::MonthYear => format!("({r}<>\"\")*(YEAR({r})=VALUE(RIGHT({place},4)))*(MONTH({r})=VALUE(LEFT({place},2)))"),
                Part::MonthStart => format!("ISNUMBER({r})*({r}>={place})*({r}<EDATE({place},1))"),
                part => dated(group.column, part, &format!("={place}")),
            });
        }
        if let Some(amount @ Amount::Pair(..)) = amount {
            // Dòng thiếu một trong các số thì không tính; luôn giữ ít nhất một điều kiện để cộng được cả mảng.
            let columns = amount.columns();
            let blank = |column: &&usize| self.source.columns[*column].cells.contains(&Seen::Empty);
            let mut guards: Vec<_> = columns.iter().filter(blank).collect();
            if guards.is_empty() && factors.is_empty() {
                guards.extend(columns.first());
            }
            factors.extend(guards.into_iter().map(|column| format!("ISNUMBER({})", range(*column))));
        }
        let target = amount.map(|amount| amount.excel(self.source));
        if measure.call == Call::Count {
            factors.extend(target.iter().map(|target| format!("({target}<>\"\")")));
        }
        // Một điều kiện đứng một mình là đúng/sai, phải nhân 1 mới cộng được.
        let mask = if factors.len() == 1 { format!("{}*1", factors[0]) } else { factors.join("*") };
        match (measure.call, target) {
            (Call::Sum, Some(target)) if mask.is_empty() => format!("SUM({target})"),
            (Call::Sum, Some(target)) => format!("SUMPRODUCT({mask},{target})"),
            (Call::Average, Some(target)) if mask.is_empty() => format!("IFERROR(AVERAGE({target}),\"\")"),
            (Call::Average, Some(target)) => {
                format!("IFERROR(SUMPRODUCT({mask},{target})/SUMPRODUCT({mask}*ISNUMBER({target})),\"\")")
            }
            _ if mask.is_empty() => format!("ROWS({})", self.any_range()),
            _ => format!("SUMPRODUCT({mask})"),
        }
    }
}

/// Công thức cho kết quả lấy ra từng dòng: mỗi ô trỏ về ô gốc, cột tính thêm thành phép tính trên các ô đó.
pub struct RowFormulas {
    pub cells: Vec<Vec<Option<String>>>,
    pub used: BTreeSet<usize>,
    pub rows: BTreeSet<usize>,
}

pub fn for_rows(db: &WorkbookDb, sql: &str, expected: &[Vec<Cell>], source: &Source) -> Result<Option<RowFormulas>> {
    let Some(spec) = Spec::read(db, sql).filter(|spec| !spec.grouped && spec.table == source.alias) else { return Ok(None) };
    let Some(table) = db.table(&spec.table) else { return Ok(None) };
    let width = expected.first().map_or(0, Vec::len);
    if expected.is_empty() || expected.len() * width > MAX_ROW_FORMULAS {
        return Ok(None);
    }
    let mut columns: Vec<Value> = Vec::new();
    for item in &spec.items {
        let Item::Plain(ast) = item else { return Ok(None) };
        if ast["type"] != "STAR" {
            columns.push(ast.clone());
            continue;
        }
        let changed = ["exclude_list", "replace_list", "qualified_exclude_list", "rename_list"];
        if changed.iter().any(|list| ast[*list].as_array().is_some_and(|list| !list.is_empty())) || !ast["expr"].is_null() {
            return Ok(None);
        }
        let all = table.columns.iter();
        columns.extend(all.map(|c| serde_json::json!({"type": "COLUMN_REF", "column_names": [c.alias]})));
    }
    let output = db.query(&spec.with_row_numbers(db)?)?.rows;
    if columns.len() != width || output.len() != expected.len() {
        return Ok(None);
    }
    let (mut used, mut rows) = (BTreeSet::new(), BTreeSet::new());
    let mut cells = Vec::new();
    for (row, expected) in output.iter().zip(expected) {
        let (Some(at), true) = (number(&row[0]).map(|n| n as usize).filter(|at| *at < source.rows.len()), row[1..] == expected[..]) else {
            return Ok(None);
        };
        rows.insert(at);
        let line = columns.iter().zip(expected).map(|(ast, cell)| {
            let mut read = BTreeSet::new();
            let (formula, value) = expression(db, source, ast, at, &mut read)?;
            let same = match (&value, Seen::of_cell(cell)) {
                (Seen::Number(a), Seen::Number(b)) => (a - b).abs() <= 1e-9 * b.abs().max(1.0),
                (_, Seen::Empty) => false,
                (a, b) => *a == b,
            };
            same.then(|| {
                used.extend(read);
                formula
            })
        });
        cells.push(line.collect::<Vec<_>>());
    }
    let any = cells.iter().flatten().any(Option::is_some);
    Ok(any.then_some(RowFormulas { cells, used, rows }))
}

/// Công thức và giá trị của một biểu thức trên dòng `row`.
fn expression(db: &WorkbookDb, source: &Source, ast: &Value, row: usize, read: &mut BTreeSet<usize>) -> Option<(String, Seen)> {
    if let Some(column) = source.column(db, ast) {
        read.insert(column);
        let found = &source.columns[&column];
        return Some((format!("{}{}{}", source.prefix, found.letter, source.rows[row]), found.cells[row].clone()));
    }
    if is_constant(ast) {
        let value = number(&constant(ast, false)?)?;
        return Some((value.to_string(), Seen::Number(value)));
    }
    let name = ast["function_name"].as_str()?;
    let parts = arguments(ast).into_iter().map(|part| expression(db, source, part, row, read)).collect::<Option<Vec<_>>>()?;
    let numbers = parts.iter().map(|(_, value)| value.number()).collect::<Option<Vec<_>>>()?;
    let (formula, value) = match (name, &numbers[..]) {
        ("+" | "-" | "*" | "/", [a, b]) => {
            let value = match name {
                "+" => a + b,
                "-" => a - b,
                "*" => a * b,
                _ => a / b,
            };
            (format!("({}{name}{})", parts[0].0, parts[1].0), value)
        }
        ("round", [a, b]) => {
            let scale = 10f64.powf(*b);
            (format!("ROUND({},{})", parts[0].0, parts[1].0), (a * scale).round() / scale)
        }
        ("abs", [a]) => (format!("ABS({})", parts[0].0), a.abs()),
        _ => return None,
    };
    value.is_finite().then_some((formula, Seen::Number(value)))
}
