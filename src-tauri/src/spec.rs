//! Đọc câu SQL của AI thành các phần app hiểu được: Sheet nào, chia nhóm theo gì, tính gì, lọc ra sao.
//! Nhờ vậy app tự dựng được bảng chéo có tổng và viết lại phép tính thành công thức Excel.
//! Câu phức tạp hơn (JOIN, subquery, HAVING...) thì trả về `None` và giữ nguyên kết quả của SQL.

use serde_json::{json, Value};

use crate::{db::WorkbookDb, error::Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Call {
    Sum,
    /// `COUNT(*)`
    Rows,
    /// `COUNT(cột)`
    Count,
    CountDistinct,
    Average,
    Min,
    Max,
}

impl Call {
    /// Tổng của các nhóm bằng tổng chung.
    pub fn adds_up(self) -> bool {
        matches!(self, Self::Sum | Self::Rows | Self::Count)
    }

    fn sql(self, argument: &str) -> String {
        match self {
            Self::Sum => format!("sum({argument})"),
            Self::Rows => "count(*)".into(),
            Self::Count => format!("count({argument})"),
            Self::CountDistinct => format!("count(DISTINCT {argument})"),
            Self::Average => format!("avg({argument})"),
            Self::Min => format!("min({argument})"),
            Self::Max => format!("max({argument})"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Measure {
    pub call: Call,
    pub argument: Option<Value>,
}

impl Measure {
    pub const ROWS: Self = Self { call: Call::Rows, argument: None };
}

/// Một cột trong phần SELECT.
#[derive(Debug, Clone)]
pub enum Item {
    /// Cột chia nhóm, hoặc cột lấy nguyên khi câu SQL không tính tổng.
    Plain(Value),
    Measure(Measure),
    /// Biểu thức gộp nhiều phép tính, vd tỷ trọng.
    Other,
}

#[derive(Debug, Clone)]
pub struct Spec {
    statement: Value,
    pub table: String,
    pub items: Vec<Item>,
    /// Có tính tổng hoặc chia nhóm; ngược lại là lấy ra từng dòng.
    pub grouped: bool,
    pub limited: bool,
    /// Câu SQL có tự xếp thứ tự.
    pub ordered: bool,
}

const AGGREGATES: [(&str, Call); 5] =
    [("sum", Call::Sum), ("count", Call::Count), ("avg", Call::Average), ("min", Call::Min), ("max", Call::Max)];

impl Spec {
    pub fn read(db: &WorkbookDb, sql: &str) -> Option<Self> {
        let statement = parse(db, sql)?;
        let node = &statement["statements"][0]["node"];
        let simple = node["type"] == "SELECT_NODE"
            && node["cte_map"]["map"].as_array().is_none_or(Vec::is_empty)
            && ["having", "sample", "qualify"].iter().all(|part| node[part].is_null())
            && node["group_sets"].as_array().is_none_or(|sets| sets.len() <= 1)
            && node["from_table"]["type"] == "BASE_TABLE"
            && node["from_table"]["sample"].is_null();
        if !simple {
            return None;
        }
        let modifiers: Vec<_> = node["modifiers"].as_array()?.iter().map(|m| m["type"].as_str().unwrap_or_default()).collect();
        if modifiers.iter().any(|kind| !matches!(*kind, "ORDER_MODIFIER" | "LIMIT_MODIFIER")) {
            return None;
        }
        let name = node["from_table"]["table_name"].as_str()?.to_lowercase();
        let table = db.tables.iter().find(|table| table.alias == name)?.alias.clone();
        let select = node["select_list"].as_array()?;
        let groups = node["group_expressions"].as_array().map_or(0, Vec::len);
        let grouped = groups > 0 || select.iter().any(aggregates);
        let items: Vec<Item> = select.iter().map(|ast| item(ast, grouped)).collect();
        // Chia nhóm theo cột không hiện ra thì nhìn bảng không biết dòng nào của nhóm nào.
        if groups > items.iter().filter(|item| matches!(item, Item::Plain(_))).count() {
            return None;
        }
        let limited = modifiers.contains(&"LIMIT_MODIFIER");
        let ordered = modifiers.contains(&"ORDER_MODIFIER");
        Some(Self { table, items, grouped, limited, ordered, statement })
    }

    pub fn filter(&self) -> Option<&Value> {
        Some(&self.statement["statements"][0]["node"]["where_clause"]).filter(|filter| !filter.is_null())
    }

    pub fn set_filter(&mut self, filter: Value) {
        self.statement["statements"][0]["node"]["where_clause"] = filter;
    }

    pub fn groups(&self) -> Vec<Value> {
        self.items.iter().filter_map(|item| if let Item::Plain(ast) = item { Some(ast.clone()) } else { None }).collect()
    }

    /// `SELECT các cột FROM bảng WHERE điều kiện`, bỏ chia nhóm, sắp xếp và giới hạn.
    fn plain_sql(&self, db: &WorkbookDb, columns: &[(String, &Value)]) -> Result<String> {
        let mut statement = self.statement.clone();
        let node = &mut statement["statements"][0]["node"];
        let select = columns.iter().map(|(alias, ast)| {
            let mut ast = (*ast).clone();
            ast["alias"] = json!(alias);
            ast
        });
        node["select_list"] = Value::Array(select.collect());
        node["modifiers"] = json!([]);
        node["group_expressions"] = json!([]);
        node["group_sets"] = json!([]);
        node["aggregate_handling"] = json!("STANDARD_HANDLING");
        db.unparse(&statement)
    }

    /// Tính mỗi chỉ tiêu cho từng tổ hợp nhóm trong `sets`. Mỗi dòng: các cột nhóm, cờ "đã gộp" của từng cột, các chỉ tiêu.
    pub fn grouping_sql(&self, db: &WorkbookDb, groups: &[Value], measures: &[Measure], sets: &[Vec<usize>]) -> Result<String> {
        let mut columns: Vec<_> = groups.iter().enumerate().map(|(i, ast)| (format!("g{i}"), ast)).collect();
        columns.extend(measures.iter().enumerate().filter_map(|(i, m)| Some((format!("m{i}"), m.argument.as_ref()?))));
        let one = json!({"class": "CONSTANT", "type": "VALUE_CONSTANT", "alias": "", "literal": {"kind": "INTEGER", "text": "1"}});
        if columns.is_empty() {
            columns.push(("x".into(), &one));
        }
        let inner = self.plain_sql(db, &columns)?;
        let select = (0..groups.len())
            .map(|i| format!("g{i}"))
            .chain((0..groups.len()).map(|i| format!("GROUPING(g{i})")))
            .chain(measures.iter().enumerate().map(|(i, m)| m.call.sql(&format!("m{i}"))));
        let sets = sets.iter().map(|set| {
            format!("({})", set.iter().map(|i| format!("g{i}")).collect::<Vec<_>>().join(", "))
        });
        let (select, sets) = (select.collect::<Vec<_>>().join(", "), sets.collect::<Vec<_>>().join(", "));
        Ok(format!("SELECT {select} FROM ({inner}) AS nguon GROUP BY GROUPING SETS ({sets})"))
    }

    /// Câu SQL chia nhóm viết cho người đọc, và để câu hỏi sau sửa tiếp.
    pub fn grouped_sql(&self, db: &WorkbookDb, groups: &[(String, Value)], measures: &[(String, Measure)]) -> Result<String> {
        let quote = |name: &str| format!("\"{}\"", name.replace('"', "\"\""));
        let mut columns: Vec<_> = groups.iter().map(|(_, ast)| (String::new(), ast)).collect();
        let arguments: Vec<_> = measures.iter().filter_map(|(_, m)| m.argument.as_ref()).collect();
        columns.extend(arguments.iter().map(|ast| (String::new(), *ast)));
        let filtered = match self.filter() {
            Some(_) => {
                let sql = self.plain_sql(db, &[(String::new(), &star())])?;
                sql.split_once(" WHERE ").map(|(_, filter)| format!("\nWHERE {filter}")).unwrap_or_default()
            }
            None => String::new(),
        };
        let texts = columns.iter().map(|(_, ast)| self.expression_sql(db, ast)).collect::<Result<Vec<_>>>()?;
        let mut arguments = texts[groups.len()..].iter();
        let select = texts[..groups.len()].iter().zip(groups).map(|(sql, (name, ast))| {
            if column_name(ast).is_some() { sql.clone() } else { format!("{sql} AS {}", quote(name)) }
        });
        let calls = measures.iter().map(|(name, m)| {
            let argument = m.argument.as_ref().and_then(|_| arguments.next()).cloned().unwrap_or_default();
            format!("{} AS {}", m.call.sql(&argument), quote(name))
        });
        let select: Vec<_> = select.chain(calls).collect();
        let positions: Vec<_> = (1..=groups.len()).map(|n| n.to_string()).collect();
        let order = positions.join(", ");
        let grouping = if groups.is_empty() { String::new() } else { format!("\nGROUP BY {order}\nORDER BY {order}") };
        Ok(format!("SELECT {}\nFROM {}{filtered}{grouping}", select.join(", "), self.table))
    }

    fn expression_sql(&self, db: &WorkbookDb, ast: &Value) -> Result<String> {
        let mut bare = self.clone();
        bare.set_filter(Value::Null);
        let sql = bare.plain_sql(db, &[(String::new(), ast)])?;
        let text = sql.strip_prefix("SELECT ").unwrap_or(&sql);
        Ok(text.rsplit_once(" FROM ").map_or(text, |(expression, _)| expression).to_string())
    }

    /// Câu SQL như cũ, thêm số thứ tự dòng trong Sheet ở cột đầu. Chỉ dùng cho câu lấy ra từng dòng.
    pub fn with_row_numbers(&self, db: &WorkbookDb) -> Result<String> {
        let mut statement = self.statement.clone();
        let row = json!({"class": "COLUMN_REF", "type": "COLUMN_REF", "alias": "", "column_names": ["rowid"]});
        if let Some(select) = statement["statements"][0]["node"]["select_list"].as_array_mut() {
            select.insert(0, row);
        }
        db.unparse(&statement)
    }

    /// Chạy một câu đếm trên đúng các dòng đã lọc: `expressions` là SQL trên bảng `nguon`.
    pub fn over_filtered(&self, db: &WorkbookDb, expressions: &str) -> Result<String> {
        let inner = self.plain_sql(db, &[(String::new(), &star())])?;
        Ok(format!("SELECT {expressions} FROM ({inner}) AS nguon"))
    }
}

fn parse(db: &WorkbookDb, sql: &str) -> Option<Value> {
    let mut statement = db.parse(sql).ok()?;
    let from = &mut statement["statements"][0]["node"]["from_table"];
    // Chỉ có một bảng thì tên gọi tắt của bảng là thừa, và làm câu SQL viết lại bị sai.
    if from["type"] == "BASE_TABLE" {
        from["alias"] = json!("");
        drop_qualifiers(&mut statement);
    }
    Some(statement)
}

fn drop_qualifiers(ast: &mut Value) {
    if ast["type"] == "COLUMN_REF" {
        if let Some(names) = ast["column_names"].as_array_mut().filter(|names| names.len() > 1) {
            names.drain(..names.len() - 1);
        }
    }
    match ast {
        Value::Object(fields) => fields.values_mut().for_each(drop_qualifiers),
        Value::Array(items) => items.iter_mut().for_each(drop_qualifiers),
        _ => {}
    }
}

/// Bảng chéo mà AI tự trải bằng tay: `SUM(CASE WHEN chi_nhanh = 'A' THEN sl END), SUM(CASE WHEN chi_nhanh = 'B' ...)`.
pub struct Spread {
    /// Đã lọc đúng các giá trị được trải ra.
    pub spec: Spec,
    pub groups: Vec<Value>,
    pub across: Value,
    pub measure: Measure,
}

impl Spread {
    pub fn read(db: &WorkbookDb, sql: &str) -> Option<Self> {
        let mut statement = parse(db, sql)?;
        let node = &mut statement["statements"][0]["node"];
        let select = node["select_list"].as_array()?.clone();
        let asked = node["group_expressions"].as_array()?.clone();
        let groups: Vec<Value> = asked
            .into_iter()
            .map(|group| {
                // GROUP BY 1, hoặc GROUP BY tên đã đặt trong SELECT.
                let place = group["literal"]["text"].as_str().and_then(|n| n.parse::<usize>().ok()).and_then(|n| n.checked_sub(1));
                let named = || select.iter().position(|item| column_name(&group).is_some_and(|name| item["alias"].as_str().is_some_and(|a| a.to_lowercase() == name)));
                let mut group = place.or_else(named).and_then(|at| select.get(at)).cloned().unwrap_or(group);
                group["alias"] = json!("");
                group
            })
            .collect();
        let bare = |ast: &Value| {
            let mut ast = ast.clone();
            ast["alias"] = json!("");
            forget_places(&mut ast);
            ast
        };
        let (mut cells, mut others) = (Vec::new(), Vec::new());
        for ast in &select {
            match spread_cell(ast) {
                Some(cell) => cells.push(cell),
                None if aggregates(ast) => others.push(measure(ast)?),
                None if groups.iter().any(|group| bare(group) == bare(ast)) => {}
                None => return None,
            }
        }
        let (first, rest) = cells.split_first()?;
        let same = |m: &Measure| m.call == first.0.call && m.argument.as_ref().map(bare) == first.0.argument.as_ref().map(bare);
        if rest.is_empty() || !rest.iter().all(|cell| same(&cell.0) && bare(&cell.1) == bare(&first.1)) || !others.iter().all(same) {
            return None;
        }
        let across = bare(&first.1);
        let mut values = vec![across.clone()];
        values.extend(cells.iter().map(|cell| cell.2.clone()));
        let listed = json!({"class": "OPERATOR", "type": "COMPARE_IN", "alias": "", "children": values});
        let filter = match &node["where_clause"] {
            Value::Null => listed,
            old => json!({"class": "CONJUNCTION", "type": "CONJUNCTION_AND", "alias": "", "children": [old, listed]}),
        };
        let measure = first.0.clone();
        // Phần còn lại của câu phải đủ đơn giản để app hiểu: thử đọc lại với đúng một phép tính.
        node["where_clause"] = filter;
        node["select_list"] = json!([select.iter().find(|ast| aggregates(ast))?]);
        node["group_expressions"] = json!([]);
        node["group_sets"] = json!([]);
        if node["modifiers"].as_array()?.iter().any(|m| m["type"] != "ORDER_MODIFIER") {
            return None;
        }
        node["modifiers"] = json!([]);
        let spec = Spec::read(db, &db.unparse(&statement).ok()?)?;
        Some(Self { spec, groups, across, measure })
    }

    /// Các giá trị được trải ra đã là tất cả giá trị của cột, nên không cần lọc.
    pub fn listed(&self) -> Vec<String> {
        let filter = self.spec.filter();
        let last = filter.and_then(|f| if f["type"] == "CONJUNCTION_AND" { f["children"].as_array()?.last() } else { Some(f) });
        let children = last.and_then(|f| f["children"].as_array()).map(|list| &list[1..]).unwrap_or_default();
        children.iter().filter_map(|value| value["literal"]["text"].as_str().map(String::from)).collect()
    }

    pub fn drop_listed(&mut self) {
        let Some(filter) = self.spec.filter() else { return };
        let old = if filter["type"] == "CONJUNCTION_AND" { and_all(filter["children"].as_array().map(|list| &list[..list.len() - 1]).unwrap_or_default()) } else { Value::Null };
        self.spec.set_filter(old);
    }
}

fn and_all(parts: &[Value]) -> Value {
    match parts {
        [] => Value::Null,
        [one] => one.clone(),
        _ => json!({"class": "CONJUNCTION", "type": "CONJUNCTION_AND", "alias": "", "children": parts}),
    }
}

/// Vị trí trong câu SQL làm hai biểu thức giống nhau trông như khác nhau.
fn forget_places(ast: &mut Value) {
    match ast {
        Value::Object(fields) => {
            fields.remove("query_location");
            fields.values_mut().for_each(forget_places);
        }
        Value::Array(items) => items.iter_mut().for_each(forget_places),
        _ => {}
    }
}

/// (phép tính, cột được trải, giá trị) của `SUM(CASE WHEN cột = 'giá trị' THEN x ELSE 0 END)` hoặc `SUM(x) FILTER (WHERE cột = 'giá trị')`.
fn spread_cell(ast: &Value) -> Option<(Measure, Value, Value)> {
    let equals = |test: &Value| {
        let sides = (test["type"] == "COMPARE_EQUAL").then(|| (test["left"].clone(), test["right"].clone()))?;
        (column_name(&sides.0).is_some() && is_constant(&sides.1)).then_some(sides)
    };
    if ast["type"] != "FUNCTION" {
        return None;
    }
    if !ast["filter"].is_null() {
        let (column, value) = equals(&ast["filter"])?;
        let mut plain = ast.clone();
        plain["filter"] = Value::Null;
        return Some((measure(&plain)?, column, value));
    }
    let [case] = arguments(ast)[..] else { return None };
    let [check] = &case["case_checks"].as_array()?[..] else { return None };
    let (column, value) = equals(&check["when_expr"])?;
    let (then, otherwise) = (&check["then_expr"], &case["else_expr"]);
    let empty = otherwise.is_null() || otherwise["literal"]["kind"] == "NULL" || otherwise["literal"]["is_null"] == true;
    let zero = otherwise["literal"]["text"] == "0";
    let one = then["literal"]["text"] == "1";
    let measure = match ast["function_name"].as_str()? {
        "sum" if (empty || zero) && one => Measure::ROWS,
        "sum" if (empty || zero) && !is_constant(then) => Measure { call: Call::Sum, argument: Some(then.clone()) },
        "count" if empty && is_constant(then) && ast["distinct"] != true => Measure::ROWS,
        _ => return None,
    };
    Some((measure, column, value))
}

/// `*`
fn star() -> Value {
    json!({"class": "STAR", "type": "STAR", "alias": "", "relation_name": "", "exclude_list": [], "replace_list": [],
        "columns": false, "expr": null, "qualified_exclude_list": [], "rename_list": []})
}

fn item(ast: &Value, grouped: bool) -> Item {
    if !aggregates(ast) {
        return if grouped && is_constant(ast) { Item::Other } else { Item::Plain(ast.clone()) };
    }
    measure(ast).map_or(Item::Other, Item::Measure)
}

fn measure(ast: &Value) -> Option<Measure> {
    if ast["type"] != "FUNCTION" || !ast["filter"].is_null() {
        return None;
    }
    let name = ast["function_name"].as_str()?;
    if name == "count_star" {
        return Some(Measure::ROWS);
    }
    let call = AGGREGATES.iter().find(|(known, _)| *known == name)?.1;
    let distinct = ast["distinct"] == true;
    let call = match (call, distinct) {
        (Call::Count, true) => Call::CountDistinct,
        (Call::Sum | Call::Average, true) => return None,
        _ => call,
    };
    let [argument] = arguments(ast)[..] else { return None };
    // COUNT(1) là đếm dòng.
    if call == Call::Count && is_constant(argument) {
        return Some(Measure::ROWS);
    }
    (!aggregates(argument)).then(|| Measure { call, argument: Some(argument.clone()) })
}

/// Các tham số của một lời gọi hàm.
pub fn arguments(ast: &Value) -> Vec<&Value> {
    ast["arguments"].as_array().map(|list| list.iter().map(|a| a.get("expression").unwrap_or(a)).collect()).unwrap_or_default()
}

/// Tên cột, khi biểu thức chỉ là một cột.
pub fn column_name(ast: &Value) -> Option<String> {
    (ast["type"] == "COLUMN_REF").then(|| ast["column_names"].as_array()?.last()?.as_str().map(str::to_lowercase)).flatten()
}

pub fn is_constant(ast: &Value) -> bool {
    ast["class"] == "CONSTANT"
}

/// Có hàm gộp, hàm cửa sổ hoặc câu con ở bất kỳ đâu trong biểu thức.
fn aggregates(ast: &Value) -> bool {
    match ast {
        Value::Object(fields) => {
            let class = ast["class"].as_str().unwrap_or_default();
            let function = ast["function_name"].as_str().unwrap_or_default();
            matches!(class, "WINDOW" | "SUBQUERY")
                || class == "FUNCTION" && (function == "count_star" || GATHERS.contains(&function))
                || fields.values().any(aggregates)
        }
        Value::Array(items) => items.iter().any(aggregates),
        _ => false,
    }
}

const GATHERS: [&str; 19] = [
    "sum", "count", "avg", "min", "max", "mean", "median", "mode", "stddev", "variance", "string_agg", "list", "array_agg",
    "first", "last", "any_value", "arg_max", "arg_min", "quantile_cont",
];

/// Các cột được liệt kê trong SELECT của một câu có GROUP BY, tức là các cột chia nhóm.
pub fn grouped_columns(ast: &Value) -> Vec<String> {
    let node = &ast["statements"][0]["node"];
    if node["group_expressions"].as_array().is_none_or(Vec::is_empty) {
        return Vec::new();
    }
    node["select_list"].as_array().into_iter().flatten().filter_map(column_name).collect()
}

/// Các cặp (cột, giá trị chữ) mà câu SQL so sánh bằng, khác hoặc có chứa.
pub fn text_conditions(ast: &Value) -> Vec<(String, String)> {
    let mut found = Vec::new();
    collect_conditions(ast, &mut found);
    found
}

fn collect_conditions(ast: &Value, found: &mut Vec<(String, String)>) {
    let text = |value: &Value| (value["literal"]["kind"] == "STRING").then(|| value["literal"]["text"].as_str().map(String::from)).flatten();
    let parts: Vec<&Value> = match ast["type"].as_str() {
        Some("COMPARE_EQUAL" | "COMPARE_NOTEQUAL") => vec![&ast["left"], &ast["right"]],
        Some("COMPARE_IN" | "COMPARE_NOT_IN") => ast["children"].as_array().map(|list| list.iter().collect()).unwrap_or_default(),
        Some("FUNCTION") if ["bang", "chua"].contains(&ast["function_name"].as_str().unwrap_or_default()) => arguments(ast),
        _ => Vec::new(),
    };
    if let Some((column, rest)) = parts.split_first() {
        if let Some(column) = column_name(column) {
            found.extend(rest.iter().filter_map(|value| Some((column.clone(), text(value)?))));
        }
    }
    match ast {
        Value::Object(fields) => fields.values().for_each(|value| collect_conditions(value, found)),
        Value::Array(items) => items.iter().for_each(|value| collect_conditions(value, found)),
        _ => {}
    }
}
