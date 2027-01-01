//! Dựng bảng báo cáo như người làm Excel vẫn làm với PivotTable: dòng là nhóm cha rồi tới nhóm con, cột là các giá trị
//! của một phân loại ngắn (chi nhánh, tháng...), có tổng của từng nhóm và tổng cộng.
//! AI chỉ cho biết lấy Sheet nào, lọc gì, tính gì; cách bày bảng và các con số tổng do app làm nên luôn khớp nhau.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Value};

use crate::{
    analysis::{contains_words, format_number, number},
    db::{column_format, Cell, ColumnFormat, ColumnRole, OutputColumn, QueryOutput, Table, WorkbookDb},
    error::Result,
    sheets::is_unnamed,
    spec::{arguments, column_name, is_constant, Call, Item, Measure, Spec, Spread},
    text::{fold, Language},
};

/// Nhiều giá trị hơn thì bảng quá rộng để đọc.
const MAX_ACROSS: usize = 12;
/// Nhiều nhóm hơn thì đó là danh sách, không phải báo cáo.
const MAX_GROUPS: usize = 500;
const MAX_ROW_VALUES: usize = 40;
/// Số cột nhóm tối đa của một bảng, và số bảng tối đa cho một câu hỏi.
const MAX_DEPTH: usize = 4;
const MAX_TABLES: usize = 2;
/// Dòng chú thích trong câu SQL ghi cách bày bảng AI đã chọn, để xuất file hay hỏi tiếp vẫn ra đúng bảng đó.
const LAYOUT_MARK: &str = "-- bảng:";

/// Giá trị của một nhóm và ô ghi tên nhóm đó, tính từ góc trên bên trái của bảng (dòng 0 là tiêu đề).
#[derive(Debug, Clone)]
pub struct Key {
    pub group: usize,
    pub value: Cell,
    pub at: (usize, usize),
}

/// Một cột số trong bảng: chỉ tiêu nào, của riêng nhóm nào.
#[derive(Debug, Clone)]
pub struct Slot {
    /// `None` khi app không hiểu phép tính, chỉ có con số.
    pub measure: Option<Measure>,
    pub key: Option<Key>,
}

/// Bảng số cùng cách tính từng ô, đủ để viết lại thành công thức Excel.
#[derive(Debug, Clone)]
pub struct Grid {
    pub output: QueryOutput,
    pub spec: Spec,
    /// Biểu thức của từng cột chia nhóm.
    pub groups: Vec<Value>,
    /// Các nhóm mà từng dòng thuộc về; dòng tổng cộng không thuộc nhóm nào.
    pub rows: Vec<Vec<Key>>,
    /// Ứng với từng cột của `output`; `None` là cột ghi tên nhóm.
    pub slots: Vec<Option<Slot>>,
    /// Số bậc nhóm theo dòng. Dòng có ít nhóm hơn là dòng tổng.
    pub depth: usize,
}

impl Grid {
    /// Bậc của từng dòng để tô đậm và thụt lề: 0 là tổng cộng.
    pub fn levels(&self) -> Vec<usize> {
        self.rows.iter().map(Vec::len).collect()
    }

    /// Các dòng tổng, đủ để AI nhận xét mà không phải đọc cả bảng.
    fn summary(&self) -> QueryOutput {
        let top = self.output.rows.iter().zip(&self.rows).filter(|(_, keys)| self.depth <= 1 || keys.len() <= 1);
        QueryOutput { columns: self.output.columns.clone(), rows: top.map(|(row, _)| row.clone()).collect() }
    }

    /// Kết quả của chính câu SQL, không bày lại.
    pub fn flat(spec: Spec, output: QueryOutput) -> Option<Self> {
        if !spec.grouped || spec.items.len() != output.columns.len() {
            return None;
        }
        let labels: Vec<usize> = (0..spec.items.len()).filter(|&c| matches!(spec.items[c], Item::Plain(_))).collect();
        let rows = output.rows.iter().enumerate().map(|(r, row)| {
            let keys = labels.iter().enumerate();
            keys.map(|(group, &c)| Key { group, value: row[c].clone(), at: (r + 1, c) }).collect()
        });
        let slots = spec.items.iter().map(|item| match item {
            Item::Plain(_) => None,
            Item::Measure(measure) => Some(Slot { measure: Some(measure.clone()), key: None }),
            Item::Other => Some(Slot { measure: None, key: None }),
        });
        Some(Self { slots: slots.collect(), rows: rows.collect(), depth: labels.len(), groups: spec.groups(), spec, output })
    }
}

#[derive(Debug, Clone)]
pub struct Section {
    pub title: String,
    pub grid: Grid,
    /// Tên cột trải ngang.
    pub across: Option<String>,
}

#[derive(Debug)]
pub struct Report {
    /// Câu SQL của bảng đầu tiên, để câu hỏi sau nói tiếp được.
    pub sql: String,
    /// Điều người dùng cần biết về cách tính.
    pub notes: Vec<String>,
    pub sections: Vec<Section>,
}

/// Một nhóm và các con số của nó, để AI nhận xét và để soát lại lời nhận xét.
#[derive(Debug, Clone, PartialEq)]
pub struct Fact {
    /// Cột chia nhóm; trống với dòng tổng cộng.
    pub family: String,
    pub label: String,
    pub values: Vec<f64>,
}

impl Report {
    /// Các dòng tổng của bảng đầu, để biết câu trả lời ngắn hay dài.
    pub fn digest(&self) -> QueryOutput {
        self.sections.first().map(|section| section.grid.summary()).unwrap_or(QueryOutput { columns: Vec::new(), rows: Vec::new() })
    }

    /// Tổng cộng, rồi tổng của từng nhóm theo dòng và theo cột ngang của mọi bảng.
    pub fn facts(&self, language: Language) -> Vec<Fact> {
        let mut facts: Vec<Fact> = Vec::new();
        for Section { grid, .. } in &self.sections {
            let Some(last) = grid.rows.len().checked_sub(1) else { continue };
            let rows = &grid.output.rows;
            let heads: Vec<usize> = (0..grid.slots.len()).filter(|&c| grid.slots[c].as_ref().is_some_and(|s| s.key.is_some())).collect();
            let totals: Vec<usize> = (0..grid.slots.len()).filter(|&c| grid.slots[c].as_ref().is_some_and(|s| s.key.is_none())).collect();
            let values = |r: usize| totals.iter().map(|&c| number(&rows[r][c]).unwrap_or_default()).collect::<Vec<_>>();
            let families: Vec<&str> = grid.output.columns[0].name.split(" / ").collect();
            if grid.rows[last].is_empty() {
                facts.push(Fact { family: String::new(), label: language.pick("Tổng cộng", "Total").into(), values: values(last) });
                for c in heads {
                    let family = self.across_name(grid).unwrap_or_default();
                    facts.push(Fact { family, label: grid.output.columns[c].name.clone(), values: vec![number(&rows[last][c]).unwrap_or_default()] });
                }
            }
            for r in (0..rows.len()).filter(|&r| grid.rows[r].len() == 1) {
                facts.push(Fact { family: families[0].into(), label: rows[r][0].clone().plain(), values: values(r) });
            }
        }
        let mut kept: Vec<Fact> = Vec::new();
        for fact in facts {
            if !kept.contains(&fact) {
                kept.push(fact);
            }
        }
        kept
    }

    /// Tên các chỉ tiêu, theo thứ tự `Fact::values`.
    pub fn measures(&self) -> Vec<String> {
        let Some(grid) = self.sections.first().map(|s| &s.grid) else { return Vec::new() };
        let totals = grid.slots.iter().zip(&grid.output.columns).filter(|(slot, _)| slot.as_ref().is_some_and(|s| s.key.is_none()));
        totals.map(|(_, column)| column.name.clone()).collect()
    }

    fn across_name(&self, grid: &Grid) -> Option<String> {
        self.sections.iter().find(|s| std::ptr::eq(&s.grid, grid))?.across.clone()
    }
}

type Named<T> = (String, T);

/// Người dùng muốn một bảng thống kê mà không nói chia theo gì.
fn wants_breakdown(question: &str) -> bool {
    let question = fold(question);
    let has = |words: &[&str]| words.iter().any(|word| contains_words(&question, word));
    has(&["thong ke", "bao cao", "tong hop", "pivot", "pivottable", "statistics", "summarize", "summarise", "summary", "breakdown"])
        && !has(&["theo", "tung", "moi", "by", "per", "each", "liet ke", "danh sach", "list", "chi tiet"])
}

/// Một cột có thể dùng để chia nhóm.
pub struct Choice {
    /// Tên ghi trong `LAYOUT_MARK`.
    id: String,
    name: String,
    ast: Value,
    count: usize,
    values: Vec<Cell>,
}

/// Cách bày một bảng: vị trí trong danh sách `Choice`.
#[derive(Debug, PartialEq)]
pub struct Layout {
    pub rows: Vec<usize>,
    pub across: Option<usize>,
}

impl Choice {
    /// Mô tả cho AI: tên cột, số giá trị và vài giá trị mẫu.
    fn describe(&self, language: Language) -> String {
        let shown: Vec<String> = self.values.iter().take(6).map(|v| if *v == Cell::Null { blank(language).into() } else { v.clone().plain() }).collect();
        let more = if self.count > shown.len() { ", ..." } else { "" };
        let shown: String = shown.join(", ").chars().take(120).collect();
        format!("\"{}\": {} giá trị ({shown}{more})", self.name, self.count)
    }
}

/// Các phần đọc được từ câu SQL.
struct Parts {
    spec: Spec,
    groups: Vec<Named<Value>>,
    measures: Vec<Named<Measure>>,
}

fn read(db: &WorkbookDb, sql: &str, output: &QueryOutput) -> Option<Parts> {
    let spec = Spec::read(db, sql).filter(|spec| !spec.limited)?;
    let (mut groups, mut measures) = (Vec::new(), Vec::new());
    if spec.grouped {
        if spec.items.len() != output.columns.len() {
            return None;
        }
        for (item, column) in spec.items.iter().zip(&output.columns) {
            match item {
                Item::Plain(ast) => groups.push((column.name.clone(), ast.clone())),
                Item::Measure(measure) => measures.push((column.name.clone(), measure.clone())),
                Item::Other => return None,
            }
        }
    }
    Some(Parts { spec, groups, measures })
}

/// Mô tả các cột để AI chọn cách bày bảng, và AI có được tự chọn cột hay phải dùng đủ. `None` khi không có gì để chọn.
pub fn choices(db: &WorkbookDb, question: &str, sql: &str, output: &QueryOutput) -> Result<Option<(Vec<String>, bool)>> {
    let Some(parts) = read(db, sql, output) else { return Ok(None) };
    let choices = list_choices(db, question, &parts, output)?;
    let free = parts.groups.is_empty();
    let enough = if free { !choices.is_empty() } else { choices.len() >= 2 && parts.measures.len() == 1 };
    Ok(enough.then(|| (choices.iter().map(|choice| choice.describe(db.language)).collect(), free)))
}

/// Câu SQL đã chia nhóm thì chỉ bày lại các nhóm đó; chưa chia mà người dùng muốn thống kê thì xét mọi cột phân loại.
fn list_choices(db: &WorkbookDb, question: &str, parts: &Parts, output: &QueryOutput) -> Result<Vec<Choice>> {
    if !parts.groups.is_empty() {
        if !(2..=MAX_GROUPS).contains(&output.rows.len()) || !parts.measures.iter().any(|(_, m)| m.call.adds_up()) {
            return Ok(Vec::new());
        }
        let places = (0..parts.spec.items.len()).filter(|&c| matches!(parts.spec.items[c], Item::Plain(_)));
        let choices = places.zip(&parts.groups).map(|(c, (name, ast))| {
            let mut seen = HashSet::new();
            let mut values: Vec<Cell> = output.rows.iter().map(|row| row[c].clone()).filter(|v| seen.insert(format!("{v:?}"))).collect();
            natural_order(&mut values);
            Choice { id: clean_id(name), name: name.clone(), ast: ast.clone(), count: values.len(), values }
        });
        return Ok(choices.collect());
    }
    let table = db.table(&parts.spec.table).filter(|_| wants_breakdown(question));
    let Some(table) = table else { return Ok(Vec::new()) };
    let mut choices = Vec::new();
    for column in table.columns.iter().filter(|c| !is_unnamed(&c.name)) {
        let quoted = format!("\"{}\"", column.alias);
        let (id, name, sql) = match column.role() {
            ColumnRole::Date => (
                format!("thang_{}", column.alias),
                format!("{} ({})", db.language.pick("Tháng", "Month"), column.name),
                format!("strftime({}, '%Y-%m')", column.date_sql()),
            ),
            _ => (column.alias.clone(), column.name.clone(), quoted),
        };
        choices.push((id, name, sql));
    }
    if choices.is_empty() {
        return Ok(Vec::new());
    }
    let counts: Vec<_> = choices.iter().map(|(.., sql)| format!("count(DISTINCT {sql})")).chain(["count(*)".into()]).collect();
    let mut counted = db.query(&parts.spec.over_filtered(db, &counts.join(", "))?)?.rows.remove(0);
    let total = counted.pop().as_ref().and_then(number).unwrap_or_default() as usize;
    let mut found = Vec::new();
    for ((id, name, sql), count) in choices.into_iter().zip(counted) {
        // Một giá trị thì không chia được gì; quá nhiều giá trị là danh sách chứ không phải nhóm.
        // Cột số chỉ là nhóm khi lặp lại nhiều, vd mã kho 42078.
        let is_number = table.columns.iter().any(|c| c.alias == id && c.role() != ColumnRole::Group);
        let most = if is_number { MAX_ACROSS.min(total / 3) } else { MAX_ROW_VALUES };
        let count = number(&count).unwrap_or_default() as usize;
        if !(2..=most).contains(&count) {
            continue;
        }
        let rows = db.query(&parts.spec.over_filtered(db, &format!("DISTINCT {sql}"))?)?.rows;
        let mut values: Vec<Cell> = rows.into_iter().map(|mut row| row.remove(0)).collect();
        // Cột đánh dấu 0/1 để cộng, không phải để chia nhóm.
        if is_number && values.iter().all(|v| matches!(number(v), Some(0.0 | 1.0) | None)) {
            continue;
        }
        natural_order(&mut values);
        let parsed = db.parse(&format!("SELECT {sql}"))?;
        let ast = parsed["statements"][0]["node"]["select_list"][0].clone();
        found.push((sql, Choice { id, name, ast, count: values.len(), values }));
    }
    drop_twins(db, question, &parts.spec, found)
}

/// Hai cột nói cùng một thứ (mã và tên) thì chỉ giữ cột được gọi tên trong câu hỏi, hoặc cột dài hơn vì dễ hiểu hơn.
fn drop_twins(db: &WorkbookDb, question: &str, spec: &Spec, found: Vec<(String, Choice)>) -> Result<Vec<Choice>> {
    let pairs: Vec<(usize, usize)> = (0..found.len())
        .flat_map(|a| (a + 1..found.len()).map(move |b| (a, b)))
        .filter(|&(a, b)| found[a].1.count == found[b].1.count)
        .collect();
    let mut dropped = HashSet::new();
    if !pairs.is_empty() {
        let counts: Vec<_> = pairs.iter().map(|&(a, b)| format!("count(DISTINCT ({}, {}))", found[a].0, found[b].0)).collect();
        let counted = db.query(&spec.over_filtered(db, &counts.join(", "))?)?.rows.remove(0);
        let question = fold(question);
        let score = |i: usize| {
            let choice = &found[i].1;
            let length: usize = choice.values.iter().map(|v| v.clone().plain().chars().count()).sum();
            (contains_words(&question, &fold(&choice.name)), length)
        };
        for (&(a, b), count) in pairs.iter().zip(&counted) {
            if number(count) == Some(found[a].1.count as f64) {
                dropped.insert(if score(b) > score(a) { a } else { b });
            }
        }
    }
    let kept = found.into_iter().enumerate().filter(|(i, _)| !dropped.contains(i));
    Ok(kept.map(|(_, (_, choice))| choice).collect())
}

/// AI tự trải bảng chéo bằng CASE WHEN thì viết lại thành câu chia nhóm bình thường kèm cách bày,
/// để app tính tổng, xếp thứ tự và viết được công thức.
pub fn gather(db: &WorkbookDb, sql: &str) -> Option<String> {
    let mut spread = Spread::read(db, sql)?;
    let table = db.table(&spread.spec.table)?;
    let column = |ast: &Value| column_name(ast).and_then(|alias| table.columns.iter().find(|c| c.alias == alias));
    let across = column(&spread.across)?;
    let listed = spread.listed();
    if !across.values.is_empty() && across.values.iter().all(|value| listed.contains(value)) {
        spread.drop_listed();
    }
    let name = |ast: &Value| match column(ast) {
        Some(column) => column.name.clone(),
        None => ast["alias"].as_str().filter(|a| !a.is_empty()).map_or_else(|| db.language.pick("Nhóm", "Group").to_string(), String::from),
    };
    let mut groups: Vec<Named<Value>> = spread.groups.iter().filter(|g| column_name(g) != column_name(&spread.across)).map(|g| (name(g), g.clone())).collect();
    let rows: Vec<String> = groups.iter().map(|(name, _)| clean_id(name)).collect();
    groups.push((across.name.clone(), spread.across.clone()));
    let what = match (&spread.measure.call, &spread.measure.argument) {
        (Call::Rows, _) | (_, None) => db.language.pick("Số dòng", "Rows").to_string(),
        (_, Some(ast)) => format!("{} {}", db.language.pick("Tổng", "Total"), column(ast).map_or(String::new(), |c| c.name.clone())).trim().into(),
    };
    let sql = spread.spec.grouped_sql(db, &groups, &[(what, spread.measure.clone())]).ok()?;
    let mark = if rows.is_empty() { String::new() } else { format!("\n{LAYOUT_MARK} {} | {}", rows.join(", "), clean_id(&across.name)) };
    Some(sql + &mark)
}

/// Câu SQL đã kèm cách bày bảng.
pub fn has_layout(sql: &str) -> bool {
    sql.lines().any(|line| line.starts_with(LAYOUT_MARK))
}

fn clean_id(name: &str) -> String {
    name.replace([',', '|', '\n', '\r'], " ")
}

/// Trong các khoảng số của một cột, những khoảng nằm trên (`over`) hoặc dưới mức `limit`.
/// `None` khi cột không phải khoảng số, hoặc mức đó nằm giữa một khoảng.
pub fn ranges_beyond(values: &[String], limit: f64, over: bool) -> Option<Vec<String>> {
    if !are_ranges(values) {
        return None;
    }
    let mut kept = Vec::new();
    for value in values {
        let (low, side) = range_key(value)?;
        let digits = fold(value);
        let mut numbers = digits.split(|c: char| !c.is_ascii_digit() && c != '.' && c != ',').filter_map(|n| n.replace(',', ".").parse::<f64>().ok());
        let high = if side == 0 { numbers.nth(1)? } else { low };
        let (above, below) = match side {
            -1 => (false, high <= limit),
            1 => (low >= limit, false),
            _ => (low >= limit, high <= limit),
        };
        if !above && !below {
            return None;
        }
        if above == over {
            kept.push(value.clone());
        }
    }
    Some(kept)
}

/// Câu trả lời của AI: mỗi dòng một bảng, dạng `1,3 | 2` (các cột theo dòng | cột nằm ngang).
pub fn read_layouts(reply: &str, choices: usize) -> Vec<Layout> {
    let digits = |text: &str| -> Vec<usize> {
        text.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse::<usize>().ok()).filter(|n| (1..=choices).contains(n)).map(|n| n - 1).collect()
    };
    let mut layouts: Vec<Layout> = Vec::new();
    for line in reply.lines() {
        let (rows, across) = line.split_once('|').unwrap_or((line, ""));
        let (mut rows, across) = (digits(rows), digits(across).first().copied());
        let mut seen = HashSet::new();
        rows.retain(|n| Some(*n) != across && seen.insert(*n));
        rows.truncate(MAX_DEPTH - 1);
        // Chỉ chọn cột nằm ngang thì để nó thành dòng cho dễ đọc.
        let layout = if rows.is_empty() { Layout { rows: across.into_iter().collect(), across: None } } else { Layout { rows, across } };
        if !layout.rows.is_empty() && !layouts.contains(&layout) && layouts.len() < MAX_TABLES {
            layouts.push(layout);
        }
    }
    layouts
}

/// Ghi cách bày bảng vào câu SQL.
pub fn with_layouts(db: &WorkbookDb, question: &str, sql: &str, output: &QueryOutput, layouts: &[Layout]) -> Result<String> {
    let Some(parts) = read(db, sql, output) else { return Ok(sql.into()) };
    Ok(sql.to_string() + &marks(layouts, &list_choices(db, question, &parts, output)?))
}

fn marks(layouts: &[Layout], choices: &[Choice]) -> String {
    let ids = |places: &[usize]| places.iter().map(|&i| choices[i].id.as_str()).collect::<Vec<_>>().join(", ");
    let across = |layout: &Layout| layout.across.map(|i| ids(&[i])).unwrap_or_default();
    layouts.iter().map(|layout| format!("\n{LAYOUT_MARK} {} | {}", ids(&layout.rows), across(layout))).collect()
}

fn marked_layouts(sql: &str, choices: &[Choice]) -> Vec<Layout> {
    let place = |id: &str| choices.iter().position(|choice| choice.id == id.trim());
    sql.lines()
        .filter_map(|line| line.strip_prefix(LAYOUT_MARK)?.split_once('|'))
        .map(|(rows, across)| Layout { rows: rows.split(',').filter_map(place).collect(), across: place(across) })
        .filter(|layout| !layout.rows.is_empty())
        .collect()
}

/// `output`: kết quả của `sql`. Trả về `None` khi để nguyên bảng của SQL là hợp nhất.
pub fn build(db: &WorkbookDb, question: &str, sql: &str, output: &QueryOutput) -> Result<Option<Report>> {
    let Some(mut parts) = read(db, sql, output) else { return Ok(None) };
    let Some(table) = db.table(&parts.spec.table) else { return Ok(None) };
    let choices = list_choices(db, question, &parts, output)?;
    let mut layouts = marked_layouts(sql, &choices);
    if !parts.spec.grouped && choices.is_empty() {
        return Ok(None);
    }
    let note = include_boundary(db, table, &mut parts.spec, question)?;
    let Parts { spec, groups, mut measures } = parts;
    let grouped = !groups.is_empty();
    if layouts.is_empty() && !choices.is_empty() {
        layouts.extend(default_layout(&choices, grouped));
    }
    if grouped {
        // Người dùng đã nêu đủ nhóm, nên bảng nào thiếu nhóm là trả lời thiếu.
        layouts.retain(|l| l.rows.len() + usize::from(l.across.is_some()) == groups.len());
        layouts.truncate(1);
        for layout in &mut layouts {
            tidy(layout, &choices, &groups, &spec.items, output, measures.len());
        }
        if is_one_to_one(&spec.items, output) {
            layouts.clear();
        }
    } else if !choices.is_empty() {
        let best = measures.iter().position(|(_, m)| m.call.adds_up()).unwrap_or(0);
        let rows = || (db.language.pick("Số dòng", "Rows").to_string(), Measure::ROWS);
        measures = vec![if measures.is_empty() { rows() } else { measures.swap_remove(best) }];
        for layout in &mut layouts {
            if layout.across.is_some_and(|i| choices[i].count > MAX_ACROSS) {
                layout.rows.extend(layout.across.take());
            }
        }
    }
    let notes: Vec<String> = note.into_iter().collect();
    if layouts.is_empty() {
        if notes.is_empty() {
            return Ok(None);
        }
        let sql = spec.grouped_sql(db, &groups, &measures)?;
        let output = db.query(&sql)?;
        let Some(grid) = Spec::read(db, &sql).and_then(|spec| Grid::flat(spec, output)) else { return Ok(None) };
        let sections = vec![Section { title: title(&groups, &measures, db.language), grid, across: None }];
        return Ok(Some(Report { sql, notes, sections }));
    }

    let mut sections = Vec::new();
    for layout in &layouts {
        let picked = layout.rows.iter().chain(&layout.across).map(|&i| (choices[i].name.clone(), choices[i].ast.clone()));
        let picked: Vec<_> = picked.collect();
        // Chỉ một nhóm thì giữ thứ tự của câu SQL, vd xếp từ cao xuống thấp.
        let order = (grouped && spec.ordered && groups.len() == 1).then(|| {
            let at = spec.items.iter().position(|item| matches!(item, Item::Plain(_))).unwrap_or(0);
            output.rows.iter().map(|row| row[at].clone()).collect::<Vec<_>>()
        });
        sections.push(section(db, &spec, &picked, layout.across.is_some(), &measures, order.as_deref())?);
    }
    // Chỉ bày lại bảng thì giữ nguyên câu SQL của AI; chia thêm nhóm hay đổi điều kiện lọc thì phải viết lại.
    let sql = if !grouped || !notes.is_empty() {
        spec.grouped_sql(db, &groups, &measures)? + &marks(&layouts, &choices)
    } else {
        sql.to_string()
    };
    Ok(Some(Report { sql, notes, sections }))
}

/// Cách bày khi AI không chọn được: bảng chéo nếu có cột đủ ngắn, không thì theo dòng.
fn default_layout(choices: &[Choice], grouped: bool) -> Option<Layout> {
    let mut order: Vec<usize> = (0..choices.len()).collect();
    if !grouped {
        let ranges = |i: &usize| are_ranges(&choices[*i].values.iter().filter(|v| **v != Cell::Null).map(|v| v.clone().plain()).collect::<Vec<_>>());
        order.sort_by_key(|i| (!ranges(i), crate::analysis::group_rank(&choices[*i].name), choices[*i].count));
        order.truncate(2);
    }
    let across = (order.len() > 1).then(|| order.iter().copied().skip(usize::from(!grouped)).filter(|&i| choices[i].count <= MAX_ACROSS).min_by_key(|&i| choices[i].count)).flatten();
    order.retain(|i| Some(*i) != across);
    (!order.is_empty()).then_some(Layout { rows: order, across })
}

/// Số tổ hợp khác nhau của vài cột nhóm.
fn distinct(items: &[Item], output: &QueryOutput, groups: &[usize]) -> usize {
    let places: Vec<usize> = (0..items.len()).filter(|&c| matches!(items[c], Item::Plain(_))).collect();
    let keys = output.rows.iter().map(|row| groups.iter().map(|&g| format!("{:?}", row[places[g]])).collect::<Vec<_>>());
    keys.collect::<HashSet<_>>().len()
}

/// Có hai cột đi thành cặp, vd mã khách và tên khách: bảng phẳng dễ đọc hơn.
fn is_one_to_one(items: &[Item], output: &QueryOutput) -> bool {
    let groups = items.iter().filter(|item| matches!(item, Item::Plain(_))).count();
    let counts: Vec<usize> = (0..groups).map(|i| distinct(items, output, &[i])).collect();
    (0..groups).any(|i| (i + 1..groups).any(|j| counts[i] == counts[j] && distinct(items, output, &[i, j]) == counts[i]))
}

/// Sửa cách bày cho đọc được: cột ngang không quá nhiều giá trị và không lặp lại nhóm khác, nhóm cha đứng trước nhóm con.
fn tidy(layout: &mut Layout, choices: &[Choice], groups: &[Named<Value>], items: &[Item], output: &QueryOutput, measures: usize) {
    let counts: Vec<usize> = choices.iter().map(|choice| choice.count).collect();
    // Biết giá trị của `a` thì biết luôn giá trị của `b`, vd sản phẩm → nhóm hàng.
    let implies = |a: usize, b: usize| distinct(items, output, &[a, b]) == counts[a];
    if let Some(across) = layout.across {
        let nested = (0..groups.len()).any(|i| i != across && (implies(i, across) || implies(across, i)));
        if measures > 1 || counts[across] > MAX_ACROSS || nested {
            layout.rows.extend(layout.across.take());
        }
    }
    let nested = layout.rows.iter().any(|&a| layout.rows.iter().any(|&b| a != b && implies(a, b)));
    if nested {
        layout.rows.sort_by_key(|&i| counts[i]);
    }
}

fn title(groups: &[Named<Value>], measures: &[Named<Measure>], language: Language) -> String {
    let (and, by) = (language.pick(" và ", " and "), language.pick("theo", "by"));
    let what = match measures {
        [(name, _)] => name.as_str(),
        _ => language.pick("Tổng hợp", "Summary"),
    };
    match groups.split_last() {
        None => what.to_string(),
        Some(((last, _), [])) => format!("{what} {by} {last}"),
        Some(((last, _), rest)) => {
            let rest: Vec<_> = rest.iter().map(|(name, _)| name.as_str()).collect();
            format!("{what} {by} {}{and}{last}", rest.join(", "))
        }
    }
}

/// "Trên 30 ngày" trong khi file đã chia sẵn nhóm "<30 ngày", "30-60 ngày": theo cách chia của file thì
/// đúng 30 ngày thuộc nhóm trên, nên tính luôn các dòng đó và nói rõ cho người dùng.
fn include_boundary(db: &WorkbookDb, table: &Table, spec: &mut Spec, question: &str) -> Result<Option<String>> {
    static OVER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(?:tren|over|above|more than) (\d+)").unwrap());
    let question = fold(question);
    let asked: HashSet<&str> = OVER.captures_iter(&question).filter_map(|found| Some(found.get(1)?.as_str())).collect();
    let Some(mut filter) = spec.filter().cloned().filter(|_| !asked.is_empty()) else { return Ok(None) };
    let conditions: Vec<&mut Value> = if filter["type"] == "CONJUNCTION_AND" {
        filter["children"].as_array_mut().map(|list| list.iter_mut().collect()).unwrap_or_default()
    } else {
        vec![&mut filter]
    };
    for condition in conditions {
        let limit = condition["right"]["literal"]["text"].as_str().filter(|limit| asked.contains(limit)).map(String::from);
        let (Some(limit), Some(alias)) = (limit, column_name(&condition["left"])) else { continue };
        let Some(column) = table.columns.iter().find(|c| c.alias == alias) else { continue };
        if condition["type"] != "COMPARE_GREATERTHAN" || column.role() != ColumnRole::Measure {
            continue;
        }
        for ranges in table.columns.iter().filter(|c| c.role() == ColumnRole::Group) {
            let sql = format!(
                "SELECT \"{r}\", min(\"{c}\") = {limit} AND max(\"{c}\") > {limit}, count(*) FILTER (\"{c}\" = {limit}) \
                 FROM \"{t}\" WHERE \"{r}\" IS NOT NULL AND \"{c}\" IS NOT NULL GROUP BY 1 LIMIT 41",
                r = ranges.alias, c = column.alias, t = table.alias
            );
            let found = db.query(&sql)?.rows;
            let names: Vec<String> = found.iter().map(|row| row[0].clone().plain()).collect();
            let holding: Vec<_> = found.iter().filter(|row| row[2] != Cell::Int(0)).collect();
            let [holder] = holding[..] else { continue };
            if holder[1] != Cell::Bool(true) || !are_ranges(&names) {
                continue;
            }
            condition["type"] = json!("COMPARE_GREATERTHANOREQUALTO");
            let name = holder[0].clone().plain();
            spec.set_filter(filter);
            let count = spec.over_filtered(db, &format!("count(*) FILTER (\"{}\" = {limit})", column.alias))?;
            let count = db.query(&count)?.rows[0][0].clone().plain();
            if count == "0" {
                return Ok(None);
            }
            return Ok(Some(db.language.pick(
                format!("Đã tính cả {count} dòng có {} đúng bằng {limit}, vì trong file các dòng này thuộc nhóm \"{name}\".", column.name),
                format!("This includes {count} rows where {} is exactly {limit}, because the file puts them in \"{name}\".", column.name),
            )));
        }
    }
    Ok(None)
}

/// Các giá trị là những khoảng số: "<30 ngày", "30-60 ngày", ">365 ngày".
fn are_ranges(values: &[String]) -> bool {
    let open = values.iter().filter(|value| range_key(value).is_some_and(|(_, side)| side != 0)).count();
    values.len() >= 2 && open > 0 && values.iter().all(|value| range_key(value).is_some())
}

/// (số đầu tiên, -1 nếu là "dưới", 1 nếu là "trên").
fn range_key(value: &str) -> Option<(f64, i8)> {
    static RANGE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:(<|≤|duoi|under|below)|(>|≥|tren|hon|over|above))?\s*=?\s*(?:tu\s+|from\s+)?(\d+(?:[.,]\d+)?)\s*(-|–|den|to|\+)?").unwrap()
    });
    let value = fold(value);
    let found = RANGE.captures(&value)?;
    let side = match (found.get(1), found.get(2), found.get(4).map(|m| m.as_str())) {
        (Some(_), ..) => -1,
        (_, Some(_), _) | (_, _, Some("+")) => 1,
        (_, _, Some(_)) => 0,
        _ => return None,
    };
    Some((found[3].replace(',', ".").parse().ok()?, side))
}

/// Thứ tự người đọc mong đợi: số tăng dần, "<30" trước "30-60", "Tháng 2" trước "Tháng 10", ô trống cuối cùng.
fn natural_order(values: &mut [Cell]) {
    let texts: Vec<String> = values.iter().filter(|v| **v != Cell::Null).map(|v| v.clone().plain()).collect();
    let ranges = are_ranges(&texts);
    let pad = |text: &str| {
        let (mut out, mut digits) = (String::new(), String::new());
        for c in fold(text).chars().chain(['\0']) {
            if c.is_ascii_digit() {
                digits.push(c);
                continue;
            }
            if !digits.is_empty() {
                out += &format!("{:0>20}", std::mem::take(&mut digits));
            }
            out.push(c);
        }
        out
    };
    values.sort_by_cached_key(|value| {
        let text = value.clone().plain();
        let range = range_key(&text).filter(|_| ranges).map_or((0, 0), |(n, side)| ((n * 1000.0) as i64, side));
        let size = match value {
            Cell::Int(v) => *v * 1000,
            Cell::Float(v) => (*v * 1000.0) as i128,
            Cell::DateTime(at) => at.and_utc().timestamp().into(),
            _ => 0,
        };
        (*value == Cell::Null, range, size, pad(&text))
    });
}

/// Tính một bảng có tổng ở mọi bậc. `across`: cột nhóm cuối cùng trải ngang. `order`: thứ tự của nhóm đầu.
fn section(
    db: &WorkbookDb,
    spec: &Spec,
    groups: &[Named<Value>],
    across: bool,
    measures: &[Named<Measure>],
    order: Option<&[Cell]>,
) -> Result<Section> {
    let language = db.language;
    let depth = groups.len() - usize::from(across);
    let mut sets = Vec::new();
    for level in 0..=depth {
        let rows: Vec<usize> = (0..level).collect();
        if across {
            sets.push(rows.iter().copied().chain([depth]).collect());
        }
        sets.push(rows);
    }
    let asts: Vec<Value> = groups.iter().map(|(_, ast)| ast.clone()).collect();
    let calls: Vec<Measure> = measures.iter().map(|(_, m)| m.clone()).collect();
    let computed = db.query(&spec.grouping_sql(db, &asts, &calls, &sets)?)?;

    let id = |path: &[Cell], column: Option<&Cell>| format!("{path:?}|{column:?}");
    let mut values: HashMap<String, Vec<Cell>> = HashMap::new();
    let mut children: HashMap<String, Vec<Cell>> = HashMap::new();
    let mut heads: Vec<Cell> = Vec::new();
    for row in computed.rows {
        let (keys, rest) = row.split_at(groups.len());
        let (merged, numbers) = rest.split_at(groups.len());
        let level = merged[..depth].iter().take_while(|flag| **flag == Cell::Int(0)).count();
        let column = (across && merged[depth] == Cell::Int(0)).then(|| &keys[depth]);
        let path = &keys[..level];
        if let (Some((last, parent)), None) = (path.split_last(), column) {
            children.entry(id(parent, None)).or_default().push(last.clone());
        }
        if let (0, Some(head)) = (level, column) {
            heads.push(head.clone());
        }
        values.insert(id(path, column), numbers.to_vec());
    }
    natural_order(&mut heads);
    for (parent, list) in &mut children {
        natural_order(list);
        if let Some(order) = order.filter(|_| *parent == id(&[], None)) {
            list.sort_by_key(|value| order.iter().position(|o| o == value).unwrap_or(usize::MAX));
        }
    }

    // Từng dòng: nhóm cha, các nhóm con của nó, rồi tới nhóm cha tiếp theo; tổng cộng ở cuối.
    let mut paths: Vec<Vec<Cell>> = Vec::new();
    let mut waiting: Vec<Vec<Cell>> = vec![Vec::new()];
    while let Some(path) = waiting.pop() {
        for child in children.get(&id(&path, None)).into_iter().flatten().rev() {
            waiting.push(path.iter().chain([child]).cloned().collect());
        }
        if !path.is_empty() {
            paths.push(path);
        }
    }
    paths.push(Vec::new());

    let mut slots = vec![None];
    let name = |(name, ast): &Named<Value>, value: &Cell| head_title(name, ast, value, language);
    let mut columns = vec![groups[..depth].iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(" / ")];
    for value in &heads {
        let key = Key { group: depth, value: value.clone(), at: (0, slots.len()) };
        slots.push(Some(Slot { measure: Some(calls[0].clone()), key: Some(key) }));
        columns.push(name(&groups[depth], value));
    }
    for (name, measure) in measures {
        slots.push(Some(Slot { measure: Some(measure.clone()), key: None }));
        columns.push(if across { language.pick("Tổng cộng", "Total").into() } else { name.clone() });
    }

    let mut written: HashMap<String, usize> = HashMap::new();
    let (mut rows, mut cells) = (Vec::new(), Vec::new());
    for path in paths {
        let r = rows.len() + 1;
        written.insert(id(&path, None), r);
        let keys = (0..path.len()).map(|group| {
            let at = (written[&id(&path[..=group], None)], 0);
            Key { group, value: path[group].clone(), at }
        });
        rows.push(keys.collect::<Vec<_>>());
        let label = match path.last() {
            None => Cell::Text(language.pick("Tổng cộng", "Grand total").into()),
            Some(Cell::Null) => Cell::Text(blank(language).into()),
            Some(value) => value.clone(),
        };
        let mut line = vec![label];
        for value in &heads {
            line.push(values.get(&id(&path, Some(value))).map_or(Cell::Null, |numbers| numbers[0].clone()));
        }
        line.extend(values.get(&id(&path, None)).cloned().unwrap_or(vec![Cell::Null; measures.len()]));
        cells.push(line);
    }

    let formats: Vec<ColumnFormat> = (0..slots.len())
        .map(|c| match &slots[c] {
            None => column_format(&columns[0], cells.iter().take(cells.len() - 1).map(|row: &Vec<Cell>| &row[0])),
            // Cùng một chỉ tiêu thì mọi cột phải cùng kiểu số.
            Some(_) if across => column_format(&measures[0].0, cells.iter().flat_map(|row| &row[1..])),
            Some(_) => column_format(&columns[c], cells.iter().map(|row| &row[c])),
        })
        .collect();
    let columns = columns.into_iter().zip(formats).map(|(name, format)| OutputColumn { name, format }).collect();
    let grid = Grid { output: QueryOutput { columns, rows: cells }, spec: spec.clone(), groups: asts, rows, slots, depth };
    let across = across.then(|| groups[depth].0.clone());
    Ok(Section { title: title(groups, measures, language), grid, across })
}

pub fn blank(language: Language) -> &'static str {
    language.pick("(Trống)", "(Blank)")
}

/// Tiêu đề của một cột trải ngang. Số tháng đứng một mình thì không ai hiểu, nên ghi kèm "Tháng".
fn head_title(name: &str, ast: &Value, value: &Cell, language: Language) -> String {
    match value {
        Cell::Null => blank(language).into(),
        Cell::Int(number) if *number < 100 && is_time_part(ast) => format!("{name} {number}"),
        Cell::Int(number) => number.to_string(),
        Cell::Float(number) => format_number(*number, language),
        other => other.clone().plain(),
    }
}

/// `month(cột)`, `quarter(cột)`...
pub fn is_time_part(ast: &Value) -> bool {
    let name = ast["function_name"].as_str().unwrap_or_default();
    matches!(name, "month" | "quarter" | "week" | "year" | "day") && arguments(ast).iter().all(|a| !is_constant(a))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_xlsxwriter::Workbook;

    /// Xe tồn kho: số ngày đã được file chia sẵn thành nhóm, đúng 30 ngày thuộc nhóm "30-60 ngày".
    fn stock() -> WorkbookDb {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Tồn kho.xlsx");
        let mut book = Workbook::new();
        let sheet = book.add_worksheet().set_name("DATA_TỒN").unwrap();
        for (c, title) in ["Chi nhánh", "Số ngày", "HM Tồn", "Nhóm xe", "SL"].iter().enumerate() {
            sheet.write(0, c as u16, *title).unwrap();
        }
        let rows = [
            ("Thủ Đức", 5, "<30 Ngày", "Vision"), ("Thủ Đức", 30, "30-60 ngày", "Vision"), ("Thủ Đức", 45, "30-60 ngày", "SH"),
            ("Gò Vấp", 400, ">365 ngày", "SH"), ("Gò Vấp", 61, "61-90 ngày", "Vision"), ("Gò Vấp", 31, "30-60 ngày", "Vision"),
            ("Gò Vấp", 2, "<30 Ngày", ""), ("Gò Vấp", 50, "30-60 ngày", ""), ("Thủ Đức", 7, "<30 Ngày", "SH"),
            ("Thủ Đức", 366, ">365 ngày", "SH"), ("Gò Vấp", 88, "61-90 ngày", "Vision"),
        ];
        for (r, (branch, days, range, kind)) in rows.iter().enumerate() {
            let r = r as u32 + 1;
            sheet.write(r, 0, *branch).unwrap();
            sheet.write(r, 1, *days).unwrap();
            sheet.write(r, 2, *range).unwrap();
            if !kind.is_empty() {
                sheet.write(r, 3, *kind).unwrap();
            }
            sheet.write(r, 4, 1).unwrap();
        }
        book.save(&path).unwrap();
        WorkbookDb::load(&path, Language::Vi).unwrap()
    }

    fn make(db: &WorkbookDb, question: &str, sql: &str) -> Option<Report> {
        build(db, question, sql, &db.query(sql).unwrap()).unwrap()
    }

    fn lines(section: &Section) -> Vec<String> {
        let rows = section.grid.output.rows.iter().zip(section.grid.levels());
        rows.map(|(row, level)| format!("{level} {}", row.iter().map(|c| c.clone().plain()).collect::<Vec<_>>().join("|"))).collect()
    }

    #[test]
    fn builds_the_cross_table_the_ai_chose() {
        let db = stock();
        let question = "trong sheet DATA_tồn, thống kê các xe đang tồn kho trên 30 ngày";
        let sql = "SELECT SUM(sl) AS \"Số xe tồn\" FROM data_ton WHERE so_ngay > 30";
        let output = db.query(sql).unwrap();
        let (shown, free) = choices(&db, question, sql, &output).unwrap().unwrap();
        assert!(free && shown.len() == 3, "{shown:?}");
        assert_eq!(shown[1], "\"HM Tồn\": 3 giá trị (30-60 ngày, 61-90 ngày, >365 ngày)");

        let marked = with_layouts(&db, question, sql, &output, &read_layouts("2,3 | 1", shown.len())).unwrap();
        let report = make(&db, question, &marked).unwrap();
        let [section] = &report.sections[..] else { panic!() };
        assert_eq!(section.title, "Số xe tồn theo HM Tồn, Nhóm xe và Chi nhánh");
        let names: Vec<_> = section.grid.output.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["HM Tồn / Nhóm xe", "Gò Vấp", "Thủ Đức", "Tổng cộng"]);
        // Xe đúng 30 ngày được tính vì file xếp vào nhóm "30-60 ngày"; nhóm xếp theo số ngày chứ không theo chữ cái.
        let expected = [
            "1 30-60 ngày|2|2|4", "2 SH||1|1", "2 Vision|1|1|2", "2 (Trống)|1||1", "1 61-90 ngày|2||2", "2 Vision|2||2",
            "1 >365 ngày|1|1|2", "2 SH|1|1|2", "0 Tổng cộng|5|3|8",
        ];
        assert_eq!(lines(section), expected);
        assert!(report.notes[0].contains("1 dòng có Số ngày đúng bằng 30") && report.notes[0].contains("30-60 ngày"), "{:?}", report.notes);
        assert_eq!(section.grid.summary().rows.len(), 4);

        // Xuất file dựng lại từ câu SQL đã lưu phải ra đúng bảng này.
        assert!(report.sql.contains("so_ngay >= 30") && report.sql.contains("hm_ton, nhom_xe | chi_nhanh"), "{}", report.sql);
        let again = make(&db, question, &report.sql).unwrap();
        assert_eq!(lines(&again.sections[0]), expected);
        // AI không chọn được thì vẫn có bảng.
        assert!(make(&db, question, sql).unwrap().sections[0].grid.output.rows.len() > 3);
    }

    #[test]
    fn rearranges_only_when_it_helps() {
        let db = stock();
        let by_two = "SELECT nhom_xe, chi_nhanh, COUNT(*) AS \"Số xe\" FROM data_ton GROUP BY 1, 2 ORDER BY 3 DESC";
        let report = make(&db, "số xe theo nhóm xe, mỗi chi nhánh một cột", by_two).unwrap();
        assert_eq!(report.sql, by_two);
        assert_eq!(lines(&report.sections[0]), ["1 SH|1|3|4", "1 Vision|3|2|5", "1 (Trống)|2||2", "0 Tổng cộng|6|5|11"]);

        // Một nhóm: giữ thứ tự của câu SQL, thêm dòng tổng; trung bình chung tính từ dữ liệu gốc chứ không cộng lại.
        let one = make(&db, "theo chi nhánh", "SELECT chi_nhanh, SUM(sl) AS n, AVG(so_ngay) AS tb FROM data_ton GROUP BY 1 ORDER BY 2 DESC").unwrap();
        let rows = lines(&one.sections[0]);
        assert!(rows[0].starts_with("1 Gò Vấp|6|105.3"), "{rows:?}");
        assert!(rows[2].starts_with("0 Tổng cộng|11|98.6"), "{rows:?}");

        for (question, sql) in [
            ("top 1 chi nhánh", "SELECT chi_nhanh, SUM(sl) FROM data_ton GROUP BY 1 ORDER BY 2 DESC LIMIT 1"),
            ("liệt kê xe", "SELECT * FROM data_ton"),
            ("bao nhiêu xe", "SELECT COUNT(*) FROM data_ton"),
            ("tuổi trung bình theo chi nhánh", "SELECT chi_nhanh, AVG(so_ngay) FROM data_ton GROUP BY 1"),
            ("tỷ trọng theo chi nhánh", "SELECT chi_nhanh, SUM(sl) * 100.0 / (SELECT SUM(sl) FROM data_ton) FROM data_ton GROUP BY 1"),
        ] {
            assert!(make(&db, question, sql).is_none(), "{question}");
        }
    }

    #[test]
    fn keeps_exact_thresholds_unless_the_file_says_otherwise() {
        let db = stock();
        let count = |question: &str, sql: &str| make(&db, question, sql).map(|r| lines(&r.sections[0]));
        assert_eq!(count("bao nhiêu xe trên 30 ngày", "SELECT COUNT(*) FROM data_ton WHERE so_ngay > 30"), Some(vec!["0 8".into()]));
        // 45 nằm giữa một nhóm, và "quá 30" thì không tính đúng 30.
        assert_eq!(count("bao nhiêu xe trên 45 ngày", "SELECT COUNT(*) FROM data_ton WHERE so_ngay > 45"), None);
        assert_eq!(count("bao nhiêu xe quá 30 ngày", "SELECT COUNT(*) FROM data_ton WHERE so_ngay > 30"), None);
    }

    /// AI tự trải bảng chéo bằng tay: viết lại thành câu chia nhóm, số không đổi và có thêm tổng.
    #[test]
    fn gathers_hand_made_cross_tables() {
        let db = stock();
        let sql = "SELECT T1.hm_ton, SUM(CASE WHEN T1.chi_nhanh = 'Gò Vấp' THEN T1.sl ELSE 0 END) AS \"Gò Vấp\", \
                   SUM(CASE WHEN T1.chi_nhanh = 'Thủ Đức' THEN T1.sl ELSE 0 END) AS \"Thủ Đức\" FROM data_ton AS T1 WHERE T1.so_ngay >= 31 GROUP BY T1.hm_ton, T1.nhom_xe";
        let better = gather(&db, sql).unwrap();
        assert!(better.contains("GROUP BY 1, 2, 3") && better.contains("-- bảng: HM Tồn, Nhóm xe | Chi nhánh") && !better.contains("IN ("), "{better}");
        let report = make(&db, "x", &better).unwrap();
        assert_eq!(lines(&report.sections[0]).last().unwrap(), "0 Tổng cộng|5|2|7");
        // Đã trải hết các giá trị thì hiện thêm cả dòng chưa điền, để tổng không bị thiếu; một cột có điều kiện thì không phải bảng chéo.
        let some = "SELECT COUNT(*) FILTER (WHERE nhom_xe = 'SH') AS a, COUNT(*) FILTER (WHERE nhom_xe = 'Vision') AS b FROM data_ton GROUP BY chi_nhanh";
        assert_eq!(lines(&make(&db, "x", &gather(&db, some).unwrap()).unwrap().sections[0]), ["1 Gò Vấp|1|3|2|6", "1 Thủ Đức|3|2||5", "0 Tổng cộng|4|5|2|11"]);
        for kept in ["SELECT chi_nhanh, SUM(CASE WHEN nhom_xe = 'SH' THEN sl ELSE 0 END), SUM(sl) FROM data_ton GROUP BY 1", "SELECT chi_nhanh, SUM(sl) FROM data_ton GROUP BY 1"] {
            assert!(gather(&db, kept).is_none(), "{kept}");
        }
    }

    #[test]
    fn checks_comments_against_the_table() {
        let db = stock();
        let report = make(&db, "theo chi nhánh", "SELECT chi_nhanh, SUM(sl) AS n FROM data_ton GROUP BY 1").unwrap();
        let facts = report.facts(Language::Vi);
        assert_eq!(crate::analysis::facts_text(&facts, &report.measures(), Language::Vi), "Tổng cộng: 11\n\nTheo Chi nhánh:\nGò Vấp: 6\nThủ Đức: 5\n");
        for (line, right) in [
            ("Gò Vấp có 6 xe, Thủ Đức có 5 xe.", true), ("Gò Vấp có 5 xe.", false), ("Gò Vấp (5) và Thủ Đức (6).", false),
            ("Thủ Đức cao nhất với 5 xe.", false), ("Gò Vấp dẫn đầu với 6 trên tổng 11 xe.", true), ("Có 11 xe.", true),
            ("Gò Vấp thấp nhất với 6 xe, còn Thủ Đức có 5 xe.", false), ("Gò Vấp cao nhất với 6 xe, còn Thủ Đức thấp nhất với 5 xe.", true),
        ] {
            assert_eq!(crate::analysis::agrees(line, "x", &facts, Language::Vi), right, "{line}");
        }
        let two = make(&db, "x", "SELECT hm_ton, chi_nhanh, SUM(sl) AS n FROM data_ton GROUP BY 1, 2").unwrap().facts(Language::Vi);
        assert!(crate::analysis::agrees("Chi nhánh Gò Vấp có 6 xe.", "x", &two, Language::Vi));
        assert!(!crate::analysis::agrees("HM Tồn Gò Vấp có 6 xe.", "x", &two, Language::Vi));
        let kept = |line, rows| crate::analysis::trusted_answer(line, "Gò Vấp | 6", "x", rows).len();
        assert_eq!((kept("Không có chi nhánh nào tồn.", 3), kept("Không có xe nào.", 1), kept("Không có dữ liệu.", 2)), (0, 1, 0));
        assert_eq!(kept("Bảng không có thông tin theo chi nhánh nên chưa xác định được.", 1), 0);
        assert_eq!(crate::analysis::plain_answer(&facts, Language::Vi)[1], "Chi nhánh: cao nhất là Gò Vấp (6), thấp nhất là Thủ Đức (5).");
    }

    #[test]
    fn knows_which_ranges_are_beyond_a_limit() {
        let values: Vec<String> = ["<30 Ngày", "30-60 ngày", "61-90 ngày", ">365 ngày"].map(String::from).to_vec();
        let kept = |limit, over| ranges_beyond(&values, limit, over).map(|v| v.len());
        assert_eq!((kept(30.0, true), kept(30.0, false), kept(60.0, true), kept(45.0, true)), (Some(3), Some(1), Some(2), None));
        let wrong = |kept: &[String], listed: &[String]| crate::guard::wrong_ranges("xe tồn trên 30 ngày", "hm", &values, kept, listed).is_some();
        assert!(wrong(&values, &values) && wrong(&values, &[]) && wrong(&values[1..3], &values[1..3]));
        assert!(!wrong(&values[1..], &values[1..]) && !wrong(&values[1..3], &[]));
    }

    #[test]
    fn reads_layouts_from_loose_replies() {
        let layout = |rows: &[usize], across| Layout { rows: rows.to_vec(), across };
        assert_eq!(read_layouts("2,3 | 1", 3), [layout(&[1, 2], Some(0))]);
        assert_eq!(read_layouts("Bảng 1:\n1, 2 |\n9 | 8\n| 3", 3), [layout(&[0], None), layout(&[0, 1], None)]);
        assert!(read_layouts("không biết", 3).is_empty());
    }

    #[test]
    fn sorts_the_way_people_read() {
        let sort = |texts: &[&str]| {
            let mut cells: Vec<_> = texts.iter().map(|t| Cell::Text(t.to_string())).collect();
            natural_order(&mut cells);
            cells.into_iter().map(Cell::plain).collect::<Vec<_>>()
        };
        assert_eq!(sort(&[">365 ngày", "91-180 ngày", "<30 Ngày", "30-60 ngày"]), ["<30 Ngày", "30-60 ngày", "91-180 ngày", ">365 ngày"]);
        assert_eq!(sort(&["Tháng 10", "Tháng 2"]), ["Tháng 2", "Tháng 10"]);
        assert!(!are_ranges(&["2026-01".into(), "2026-02".into()]));
    }
}
