//! Phân tích tổng quan: app tự chọn cột và tính số bằng SQL cố định, AI chỉ viết nhận xét.
//! Model nhỏ hay bịa số, nên câu nhận xét nào có số không nằm trong bảng sẽ bị bỏ.

use std::{collections::HashSet, sync::LazyLock};

use regex::Regex;

use crate::{
    db::{Cell, ColumnFormat, ColumnRole, QueryOutput, Table, WorkbookDb},
    error::Result,
    report::Fact,
    text::{fold, mentions_blanks, Language},
    sheets::is_unnamed,
};

const MAX_MEASURES: usize = 4;
const MAX_GROUPS: usize = 2;
/// Số dòng mỗi bảng đưa cho AI đọc; bảng đầy đủ vẫn nằm trong file Excel.
const PROMPT_ROWS: usize = 12;

fn empty_group(language: Language) -> &'static str {
    language.pick("(Trống)", "(Blank)")
}

#[derive(Debug, Clone)]
pub struct Section {
    pub title: String,
    pub sql: String,
    pub output: QueryOutput,
}

#[derive(Debug)]
pub struct Analysis {
    pub sheet: String,
    pub sections: Vec<Section>,
    /// Các ý chính tính sẵn, dùng khi AI không viết được nhận xét đáng tin.
    pub facts: Vec<String>,
    language: Language,
}

/// Người dùng muốn được phân tích chứ không chỉ lấy ra một bảng?
pub fn is_requested(question: &str, tables: &[Table]) -> bool {
    let question = fold(question);
    let phrases = [
        "phan tich", "nhan xet", "danh gia", "tong quan", "xu huong", "bat thuong", "insight", "insights", "analyze",
        "analyse", "analysis", "overview", "trend", "trends", "anomaly", "anomalies",
    ];
    phrases.iter().any(|phrase| {
        // "Đánh giá", "Nhận xét" cũng có thể là tên cột.
        let is_column = tables.iter().flat_map(|t| &t.columns).any(|c| fold(&c.name).contains(phrase));
        contains_words(&question, phrase) && !is_column
    })
}

/// Trả về `None` khi file không có gì để tổng hợp.
pub fn compute(db: &WorkbookDb, question: &str) -> Result<Option<Analysis>> {
    let question = fold(question);
    let Some(table) = pick_table(&db.tables, &question) else { return Ok(None) };
    let from = quote(&table.alias);
    let language = db.language;
    let t = |vi: &'static str, en: &'static str| language.pick(vi, en);
    let show = |cell: &Cell| show(cell, language);
    let total_of = |name: &str| format!("{} {name}", t("Tổng", "Total"));

    let mut measures: Vec<_> = table.columns.iter().filter(|c| c.role() == ColumnRole::Measure).collect();
    // Cột không có tiêu đề thì không ai biết con số đó là gì, chỉ dùng khi không còn cột nào khác.
    if measures.iter().any(|c| !is_unnamed(&c.name)) {
        measures.retain(|c| !is_unnamed(&c.name));
    }
    measures.sort_by_key(|c| (!mentioned(&question, &c.name), measure_rank(&c.name)));
    measures.truncate(MAX_MEASURES);
    // Đơn giá, tỷ lệ... cộng lại thì vô nghĩa nên chỉ lấy trung bình.
    let sums: Vec<_> = measures.iter().copied().filter(|c| !is_rate(&c.name)).collect();

    let mut sections = Vec::new();
    let mut facts = Vec::new();
    let mut add = |title: String, sql: String| -> Result<Option<QueryOutput>> {
        let output = db.query(&sql)?;
        if output.rows.is_empty() {
            return Ok(None);
        }
        sections.push(Section { title, sql, output: output.clone() });
        Ok(Some(output))
    };

    if !measures.is_empty() {
        let rows: Vec<String> = measures
            .iter()
            .map(|m| {
                let total = if is_rate(&m.name) { "NULL".into() } else { format!("SUM({})::DOUBLE", quote(&m.alias)) };
                format!(
                    "SELECT {} AS \"{}\", {total} AS \"{}\", AVG({c}) AS \"{}\", \
                     MIN({c})::DOUBLE AS \"{}\", MAX({c})::DOUBLE AS \"{}\", COUNT({c}) AS \"{}\" FROM {from}",
                    literal(&m.name),
                    t("Chỉ tiêu", "Measure"),
                    t("Tổng", "Total"),
                    t("Trung bình", "Average"),
                    t("Nhỏ nhất", "Lowest"),
                    t("Lớn nhất", "Highest"),
                    t("Số dòng có số", "Rows with a number"),
                    c = quote(&m.alias),
                )
            })
            .collect();
        if let Some(output) = add(t("Tổng quan", "Overview").into(), rows.join("\nUNION ALL\n"))? {
            for row in &output.rows {
                if let (name, Some(total)) = (show(&row[0]), number(&row[1])) {
                    facts.push(format!("{}: {}.", total_of(&name), format_number(total, language)));
                }
            }
        }
    }

    for group in pick_groups(db, table, &question)? {
        let column = quote(&group.alias);
        let mut select = vec![
            format!("COALESCE({column}, {}) AS {}", literal(empty_group(language)), quote(&group.name)),
            format!("COUNT(*) AS \"{}\"", t("Số dòng", "Rows")),
        ];
        for (i, m) in sums.iter().enumerate() {
            let sum = format!("SUM({})", quote(&m.alias));
            select.push(format!("{sum} AS {}", quote(&total_of(&m.name))));
            if i == 0 {
                select.push(format!(
                    "ROUND(100.0 * {sum} / NULLIF(SUM({sum}) OVER (), 0), 1) AS {}",
                    quote(&format!("{} {} (%)", t("Tỷ trọng", "Share of"), m.name))
                ));
            }
        }
        let order = if sums.is_empty() { 2 } else { 3 };
        let sql = format!(
            "SELECT {}\nFROM {from}\nGROUP BY {column}\nORDER BY {order} DESC NULLS LAST\nLIMIT 50",
            select.join(", ")
        );
        if let Some(output) = add(format!("{} {}", t("Theo", "By"), group.name), sql)? {
            facts.extend(group_facts(&output, order - 1, !sums.is_empty(), language));
        }
    }

    if let (Some(date), Some(measure)) =
        (table.columns.iter().find(|c| c.role() == ColumnRole::Date), sums.first())
    {
        let (day, sum) = (date.date_sql(), format!("SUM({})", quote(&measure.alias)));
        let sql = format!(
            "SELECT strftime(thang, '%m/%Y') AS \"{month}\", tong AS {title}, \
             ROUND(100.0 * (tong - LAG(tong) OVER (ORDER BY thang)) / NULLIF(LAG(tong) OVER (ORDER BY thang), 0), 1) \
             AS \"{change}\"\n\
             FROM (SELECT date_trunc('month', {day}) AS thang, {sum} AS tong FROM {from} WHERE {day} IS NOT NULL GROUP BY 1)\n\
             ORDER BY thang",
            title = quote(&total_of(&measure.name)),
            month = t("Tháng", "Month"),
            change = t("So với tháng trước (%)", "Change from previous month (%)"),
        );
        let months = db.query(&sql)?;
        if (2..=60).contains(&months.rows.len()) {
            add(t("Theo tháng", "By month").into(), sql)?;
            facts.extend(month_facts(&months, language));
        }
    }

    if sections.is_empty() {
        return Ok(None);
    }
    Ok(Some(Analysis { sheet: table.name.clone(), sections, facts, language }))
}

impl QueryOutput {
    /// Bảng dưới dạng chữ cho AI đọc, số đã định dạng sẵn để AI chép nguyên.
    pub fn as_text(&self, language: Language) -> String {
        let names: Vec<_> = self.columns.iter().map(|c| c.name.as_str()).collect();
        let mut out = names.join(" | ") + "\n";
        for row in &self.rows {
            let cells = row.iter().zip(&self.columns).map(|(cell, column)| match cell {
                Cell::Null => empty_group(language).into(),
                Cell::Int(value) if *value >= 10_000 && column.format == ColumnFormat::Plain => value.to_string(),
                // Năm, mã số: để nguyên, "2.026" là sai.
                Cell::Int(value) if (1900..2100).contains(value) => value.to_string(),
                _ => show(cell, language),
            });
            out += &(cells.collect::<Vec<_>>().join(" | ") + "\n");
        }
        out
    }
}

/// Câu trả lời AI viết từ một bảng kết quả: bỏ câu có số không nằm trong bảng hay câu hỏi.
pub fn trusted_answer(reply: &str, table: &str, question: &str, rows: usize) -> Vec<String> {
    let known: HashSet<String> = numbers(table).chain(numbers(question)).chain([rows.to_string()]).collect();
    let has_blanks = mentions_blanks(table) || mentions_blanks(question);
    let lines = reply.lines().map(|line| line.trim().trim_start_matches(['-', '*', '•', '#']).trim().replace("**", ""));
    let trusted = lines.filter(|line| {
        let found = numbers(line).all(|n| known.contains(&n)) && (has_blanks || !mentions_blanks(line));
        !line.is_empty() && found && !complains(line) && !(rows > 1 && denies(line))
    });
    // Chỉ có một con số thì mọi câu sau câu đầu đều là lời thừa.
    trusted.take(if rows == 1 { 1 } else { 5 }).collect()
}

/// Chê bảng thiếu cột: điều kiện lọc không hiện thành cột nhưng app đã lọc rồi.
fn complains(line: &str) -> bool {
    let text = fold(line);
    let signs = ["bang khong co", "bang hien chi", "chua xac dinh", "khong xac dinh duoc", "khong the xac dinh", "table does not", "cannot be determined"];
    signs.iter().any(|sign| contains_words(&text, sign))
}

/// "Không có chi nhánh nào..." trong khi bảng bên cạnh có nhiều dòng.
fn denies(line: &str) -> bool {
    let text = fold(line);
    let none = text.starts_with("khong co ") && (contains_words(&text, "nao") || contains_words(&text, "so lieu") || contains_words(&text, "du lieu"));
    none || ["khong tim thay ", "there are no ", "there is no "].iter().any(|start| text.starts_with(start))
}

/// Chỗ ngắt vế câu; dấu phẩy trong "111,17" không tính.
static CLAUSES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[,;] | con | trong khi | while | but ").unwrap());

/// Lời nhận xét nhắc tên nhóm nào thì con số đi kèm phải đúng là của nhóm đó, và "cao nhất" phải đúng là cao nhất.
pub fn agrees(line: &str, question: &str, facts: &[Fact], language: Language) -> bool {
    let mut text = fold(line);
    let mut labels: Vec<(usize, &Fact)> = Vec::new();
    let mut known: Vec<(&Fact, String)> = facts.iter().map(|fact| (fact, fold(&fact.label))).collect();
    // Tên dài trước, để "Vision 125" không bị hiểu là "Vision".
    known.sort_by_key(|(_, label)| std::cmp::Reverse(label.len()));
    for (fact, label) in known.iter().filter(|(fact, label)| !fact.family.is_empty() && label.chars().any(char::is_alphabetic)) {
        while let Some(at) = text.match_indices(label.as_str()).map(|(at, _)| at).find(|&at| {
            let whole = |c: Option<char>| !c.is_some_and(char::is_alphanumeric);
            whole(text[..at].chars().next_back()) && whole(text[at + label.len()..].chars().next())
        }) {
            // "Nhóm xe 30-60 ngày": gọi nhầm tên của cách chia nhóm khác.
            let before = text[..at].trim_end();
            let called = |family: &str| before.ends_with(fold(family).as_str());
            if !called(&fact.family) && facts.iter().any(|f| !f.family.is_empty() && f.family != fact.family && called(&f.family)) {
                return false;
            }
            labels.push((at, fact));
            text.replace_range(at..at + label.len(), &"_".repeat(label.len()));
        }
    }
    labels.sort_by_key(|(at, _)| *at);
    let mut named: Vec<&Fact> = Vec::new();
    for (_, fact) in &labels {
        if !named.contains(fact) {
            named.push(fact);
        }
    }
    let shown = |fact: &Fact| fact.values.iter().flat_map(|v| numbers(&format_number(*v, language)).collect::<Vec<_>>()).collect::<Vec<_>>();
    let free: HashSet<String> = facts.iter().filter(|f| f.family.is_empty()).flat_map(shown).chain(numbers(&fold(question))).collect();
    let used: Vec<String> = numbers(&text).collect();
    if named.is_empty() {
        return true;
    }
    if !used.iter().all(|n| free.contains(n) || named.iter().any(|fact| shown(fact).contains(n))) {
        return false;
    }
    let own: Vec<&String> = used.iter().filter(|n| !free.contains(*n)).collect();
    if own.len() == named.len() && !own.iter().zip(&named).all(|(n, fact)| shown(fact).contains(n)) {
        return false;
    }
    // "Wave thấp nhất, còn SH có 76": xét riêng từng vế, vì vế sau có thể cho thấy vế trước sai.
    let one_family = named.iter().all(|fact| fact.family == named[0].family);
    let mut from = 0;
    let mut clauses = Vec::new();
    if one_family {
        for (at, mark) in CLAUSES.find_iter(&text).map(|m| (m.start(), m.as_str().len())) {
            clauses.push(from..at);
            from = at + mark;
        }
    }
    clauses.push(from..text.len());
    clauses.into_iter().all(|clause| {
        let says = |words: &[&str]| words.iter().any(|word| contains_words(&text[clause.clone()], word));
        let most = says(&["cao nhat", "nhieu nhat", "lon nhat", "dan dau", "highest", "most", "largest", "leads"]);
        let least = says(&["thap nhat", "it nhat", "nho nhat", "lowest", "fewest", "least", "smallest"]);
        let here: Vec<&Fact> = labels.iter().filter(|(at, _)| clause.contains(at)).map(|(_, fact)| *fact).collect();
        let [fact] = here[..] else { return true };
        let [value] = fact.values[..] else { return true };
        let family = || facts.iter().filter(|f| f.family == fact.family).filter_map(|f| f.values.first().copied());
        match (most, least) {
            (true, false) => family().all(|other| other <= value),
            (false, true) => family().all(|other| other >= value),
            _ => true,
        }
    })
}

/// Câu trả lời do app tự viết, khi AI không viết được câu nào đúng.
pub fn plain_answer(facts: &[Fact], language: Language) -> Vec<String> {
    let show = |value: f64| format_number(value, language);
    let mut lines = Vec::new();
    let mut families: Vec<&str> = Vec::new();
    for fact in facts {
        if !families.contains(&fact.family.as_str()) {
            families.push(&fact.family);
        }
    }
    for family in families {
        let all: Vec<(&str, f64)> = facts.iter().filter(|f| f.family == family).filter_map(|f| Some((f.label.as_str(), *f.values.first()?))).collect();
        let (Some(top), Some(low)) = (all.iter().max_by(|a, b| a.1.total_cmp(&b.1)), all.iter().min_by(|a, b| a.1.total_cmp(&b.1))) else { continue };
        lines.push(if family.is_empty() {
            format!("{}: {}.", top.0, show(top.1))
        } else {
            language.pick(
                format!("{family}: cao nhất là {} ({}), thấp nhất là {} ({}).", top.0, show(top.1), low.0, show(low.1)),
                format!("{family}: highest is {} ({}), lowest is {} ({}).", top.0, show(top.1), low.0, show(low.1)),
            )
        });
    }
    lines
}

/// Các con số của bảng báo cáo viết thành từng dòng "tên: số", dễ đọc đúng hơn bảng chéo.
pub fn facts_text(facts: &[Fact], measures: &[String], language: Language) -> String {
    let mut out = String::new();
    let mut family = "";
    for fact in facts {
        if fact.family != family {
            out += &format!("\n{} {}:\n", language.pick("Theo", "By"), fact.family);
            family = &fact.family;
        }
        let several = fact.values.len() > 1;
        let values = fact.values.iter().enumerate().map(|(i, v)| match measures.get(i).filter(|_| several) {
            Some(name) => format!("{name} {}", format_number(*v, language)),
            None => format_number(*v, language),
        });
        out += &format!("{}: {}\n", fact.label, values.collect::<Vec<_>>().join("; "));
    }
    out
}

impl Analysis {
    /// Số liệu cho AI đọc, đã định dạng sẵn để AI chép nguyên.
    pub fn prompt(&self) -> String {
        let mut out = String::new();
        for section in &self.sections {
            let names: Vec<_> = section.output.columns.iter().map(|c| c.name.as_str()).collect();
            out += &format!("## {}\n{}\n", section.title, names.join(" | "));
            for row in section.output.rows.iter().take(PROMPT_ROWS) {
                out += &row.iter().map(|cell| show(cell, self.language)).collect::<Vec<_>>().join(" | ");
                out.push('\n');
            }
            out.push('\n');
        }
        out += self.language.pick("## Ý chính đã tính sẵn\n", "## Key facts already calculated\n");
        for fact in &self.facts {
            out += &format!("- {fact}\n");
        }
        out
    }

    /// Có dòng chưa điền ở cột dùng để chia nhóm.
    pub fn has_blanks(&self) -> bool {
        let empty = Cell::Text(empty_group(self.language).into());
        self.sections.iter().any(|section| section.output.rows.iter().any(|row| row[0] == empty))
    }

    /// Giữ các gạch đầu dòng mà mọi con số đều có trong số liệu đã tính, và không nhắc tới ô trống khi không có.
    pub fn trusted_comments(&self, reply: &str) -> Vec<String> {
        let source = self.prompt();
        let known: HashSet<String> = numbers(&source).collect();
        let has_blanks = self.has_blanks() || mentions_blanks(&source);
        let comments: Vec<String> = reply
            .lines()
            .filter_map(|line| {
                let line = line.trim();
                let text = line.strip_prefix(['-', '*', '•']).map(str::trim)?;
                let text = text.replace("**", "");
                let supported = numbers(&text).all(|n| known.contains(&n))
                    && periods_match(&text, &source)
                    && (has_blanks || !mentions_blanks(&text));
                (!text.is_empty() && supported).then_some(text)
            })
            .take(7)
            .collect();
        if comments.is_empty() { self.facts.clone() } else { comments }
    }

    pub fn sql(&self) -> String {
        let parts: Vec<_> = self.sections.iter().map(|s| format!("-- {}\n{}", s.title, s.sql)).collect();
        parts.join(";\n\n")
    }
}

fn pick_table<'a>(tables: &'a [Table], question: &str) -> Option<&'a Table> {
    let has = |table: &Table, role| table.columns.iter().any(|c| c.role() == role);
    tables.iter().filter(|table| table.row_count > 0).max_by_key(|table| {
        let named = contains_words(question, &fold(&table.name));
        let columns = table.columns.iter().filter(|c| mentioned(question, &c.name)).count();
        (named, columns, has(table, ColumnRole::Measure), has(table, ColumnRole::Group), table.row_count)
    })
}

/// Cột phân nhóm: không quá ít cũng không quá nhiều giá trị khác nhau.
fn pick_groups<'a>(db: &WorkbookDb, table: &'a Table, question: &str) -> Result<Vec<&'a crate::db::Column>> {
    let candidates: Vec<_> = table.columns.iter().filter(|c| c.role() == ColumnRole::Group).collect();
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let counts: Vec<_> = candidates.iter().map(|c| format!("COUNT(DISTINCT {})", quote(&c.alias))).collect();
    let counted = db.query(&format!("SELECT {} FROM {}", counts.join(", "), quote(&table.alias)))?;
    let mut groups: Vec<_> = candidates
        .into_iter()
        .zip(&counted.rows[0])
        .filter_map(|(column, count)| {
            let distinct = number(count)? as usize;
            let named = mentioned(question, &column.name);
            let repeats = table.row_count <= 50 || distinct * 2 <= table.row_count;
            let fits = distinct >= 2 && repeats && (named || distinct <= 50);
            fits.then(|| ((!named, group_rank(&column.name), distinct), column))
        })
        .collect();
    groups.sort_by_key(|(rank, _)| *rank);
    Ok(groups.into_iter().take(MAX_GROUPS).map(|(_, column)| column).collect())
}

fn rank(name: &str, order: &[&str]) -> usize {
    let name = fold(name);
    order.iter().position(|word| name.contains(word)).unwrap_or(order.len())
}

fn measure_rank(name: &str) -> usize {
    let order = [
        "doanh thu", "doanh so", "thanh tien", "loi nhuan", "tong", "tien", "gia tri", "chi phi", "so luong",
        "revenue", "sales", "amount", "profit", "total", "value", "cost", "quantity", "qty"];
    // Cột không có tiêu đề ("Cột 5") hoặc đơn giá thì xếp cuối.
    let last = if is_rate(name) || name.starts_with("Cột ") || name.starts_with("Column ") { 100 } else { 0 };
    rank(name, &order) + last
}

pub fn group_rank(name: &str) -> usize {
    rank(name, &[
        "chi nhanh", "cnbh", "cua hang", "khu vuc", "nhom", "loai", "kenh", "san pham", "nhan vien", "khach hang",
        "branch", "store", "region", "category", "type", "channel", "product", "employee", "customer"])
}

fn is_rate(name: &str) -> bool {
    let name = fold(name);
    ["don gia", "ty le", "ti le", "ty trong", "phan tram", "gia ban", "gia niem yet", "price", "percent"].iter().any(|w| name.contains(w))
        || name.contains('%')
        || name.split(|c: char| !c.is_alphanumeric()).any(|word| matches!(word, "rate" | "ratio"))
}

fn mentioned(question: &str, title: &str) -> bool {
    let title = fold(title);
    title.len() >= 3 && contains_words(question, &title)
}

/// Tìm cụm từ theo ranh giới từ, để "loai" không khớp với "loaibo".
pub fn contains_words(text: &str, phrase: &str) -> bool {
    !phrase.is_empty()
        && text.match_indices(phrase).any(|(at, _)| {
            let before = text[..at].chars().next_back();
            let after = text[at + phrase.len()..].chars().next();
            ![before, after].into_iter().flatten().any(char::is_alphanumeric)
        })
}

fn group_facts(output: &QueryOutput, value: usize, has_share: bool, language: Language) -> Vec<String> {
    let format = |value: f64| format_number(value, language);
    // "(Trống)" là dữ liệu chưa điền, không phải một nhóm để so cao thấp.
    let empty = Cell::Text(empty_group(language).into());
    let rows: Vec<_> = output.rows.iter().filter(|row| row[0] != empty).collect();
    let (Some(first), Some(last)) = (rows.first(), rows.last()) else { return Vec::new() };
    let (label, group) = (&output.columns[value].name, &output.columns[0].name);
    let describe = |row: &[Cell]| {
        let share = row.get(value + 1).and_then(number).filter(|_| has_share).map(format);
        let share = share.map(|share| language.pick(format!(", chiếm {share}%"), format!(", {share}% of the total")));
        let amount = format(number(&row[value])?);
        Some(format!("{} ({amount}{})", show(&row[0], language), share.unwrap_or_default()))
    };
    let mut facts = Vec::new();
    if let Some(text) = describe(first) {
        facts.push(language.pick(
            format!("{label} cao nhất theo {group}: {text}."),
            format!("Highest {label} by {group}: {text}."),
        ));
    }
    // Bảng bị cắt ở 50 dòng thì dòng cuối chưa chắc là thấp nhất.
    if rows.len() >= 2 && output.rows.len() < 50 {
        if let Some(text) = describe(last) {
            facts.push(language.pick(
                format!("{label} thấp nhất theo {group}: {text}."),
                format!("Lowest {label} by {group}: {text}."),
            ));
        }
    }
    if let Some(blank) = output.rows.iter().find(|row| row[0] == empty) {
        let count = show(&blank[1], language);
        facts.push(language.pick(
            format!("Có {count} dòng chưa điền {group}, bạn nên kiểm tra lại."),
            format!("Rows with no {group}: {count}. Please check them."),
        ));
    }
    facts
}

fn month_facts(output: &QueryOutput, language: Language) -> Vec<String> {
    let format = |value: f64| format_number(value, language);
    let show = |cell: &Cell| show(cell, language);
    let label = &output.columns[1].name;
    let mut rows: Vec<_> = output.rows.iter().filter_map(|r| Some((show(&r[0]), number(&r[1])?))).collect();
    rows.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut facts = Vec::new();
    if let [(best, high), .., (worst, low)] = rows.as_slice() {
        let (high, low) = (format(*high), format(*low));
        facts.push(language.pick(
            format!("{label} cao nhất vào tháng {best} ({high})."),
            format!("{label} was highest in {best} ({high})."),
        ));
        facts.push(language.pick(
            format!("{label} thấp nhất vào tháng {worst} ({low})."),
            format!("{label} was lowest in {worst} ({low})."),
        ));
    }
    // Nêu rõ cả hai mốc thời gian để AI không gán phần trăm cho nhầm giai đoạn.
    let direction = |change: f64| {
        if change < 0.0 { language.pick("giảm", "fell") } else { language.pick("tăng", "rose") }
    };
    if let [.., before, last] = output.rows.as_slice() {
        if let Some(change) = number(&last[2]) {
            let (month, previous) = (show(&last[0]), show(&before[0]));
            let (moved, percent) = (direction(change), format(change.abs()));
            facts.push(language.pick(
                format!("Tháng {month} {moved} {percent}% so với tháng {previous}."),
                format!("{label} in {month} {moved} {percent}% compared with {previous}."),
            ));
        }
    }
    if let [first, _, .., last] = output.rows.as_slice() {
        if let (Some(from), Some(to)) = (number(&first[1]).filter(|v| *v > 0.0), number(&last[1])) {
            let change = ((to - from) / from * 1000.0).round() / 10.0;
            let (start, end) = (show(&first[0]), show(&last[0]));
            let (moved, percent) = (direction(change), format(change.abs()));
            facts.push(language.pick(
                format!("Từ tháng {start} đến tháng {end}, {label} {moved} {percent}%."),
                format!("From {start} to {end}, {label} {moved} {percent}%."),
            ));
        }
    }
    facts
}

pub fn number(cell: &Cell) -> Option<f64> {
    match cell {
        Cell::Int(value) => Some(*value as f64),
        Cell::Float(value) => Some(*value),
        _ => None,
    }
}

pub fn show(cell: &Cell, language: Language) -> String {
    number(cell).map_or_else(|| cell.clone().plain(), |value| format_number(value, language))
}

/// 1234567.5 → "1.234.567,5" (tiếng Anh: "1,234,567.5").
pub fn format_number(value: f64, language: Language) -> String {
    let (group, point) = language.pick(('.', ','), (',', '.'));
    let text = format!("{:.2}", value.abs());
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
    let mut out = String::new();
    for (i, digit) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            out.push(group);
        }
        out.push(digit);
    }
    let fraction = fraction.trim_end_matches('0');
    if !fraction.is_empty() {
        out = format!("{out}{point}{fraction}");
    }
    if value < 0.0 && out != "0" { format!("-{out}") } else { out }
}

/// Các con số trong câu, bỏ dấu câu dính ở cuối.
fn numbers(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_ascii_digit() && c != '.' && c != ',')
        .map(|part| part.trim_matches(['.', ',']).to_string())
        .filter(|part| !part.is_empty())
}

/// Câu vừa nhắc tháng vừa nêu phần trăm: tất cả phải cùng nằm trên một dòng số liệu.
/// Nếu không, con số tuy có thật nhưng dễ bị gán cho sai giai đoạn.
fn periods_match(text: &str, source: &str) -> bool {
    let months = |line: &str| -> HashSet<String> {
        let parts = line.split(|c: char| !c.is_ascii_digit() && c != '/');
        parts.filter(|part| part.contains('/')).map(|part| part.trim_matches('/').to_string()).collect()
    };
    let wanted = months(text);
    let percents: Vec<String> =
        text.split('%').rev().skip(1).filter_map(|before| numbers(before).last()).collect();
    if percents.is_empty() {
        return true;
    }
    // "tháng 10" hay "October 2026" không đối chiếu được với bảng, nên không tin.
    if names_loose_month(text) {
        return false;
    }
    wanted.is_empty()
        || source.lines().any(|line| {
            let present: HashSet<String> = numbers(line).collect();
            wanted.is_subset(&months(line)) && percents.iter().all(|p| present.contains(p))
        })
}

/// Nhắc tháng mà không ghi đủ dạng 12/2026?
fn names_loose_month(text: &str) -> bool {
    const MONTHS: [&str; 13] = [
        "thang", "january", "february", "march", "april", "may", "june", "july", "august", "september", "october",
        "november", "december",
    ];
    let text = fold(text);
    let words: Vec<&str> = text.split(|c: char| !c.is_alphanumeric() && c != '/').filter(|w| !w.is_empty()).collect();
    words.windows(2).any(|pair| {
        MONTHS.contains(&pair[0]) && pair[1].starts_with(|c: char| c.is_ascii_digit()) && !pair[1].contains('/')
    })
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_vietnamese_numbers() {
        assert_eq!(format_number(1_234_567.5, Language::Vi), "1.234.567,5");
        assert_eq!(format_number(-999.0, Language::Vi), "-999");
        assert_eq!(format_number(0.0, Language::Vi), "0");
        assert_eq!(format_number(12.345, Language::Vi), "12,35");
        assert_eq!(format_number(1_234_567.5, Language::En), "1,234,567.5");
    }

    #[test]
    fn drops_comments_with_invented_numbers() {
        let analysis = Analysis {
            sheet: "S".into(),
            sections: vec![],
            language: Language::Vi,
            facts: vec!["Tổng doanh thu: 1.200.000.".into(), "Hà Nội chiếm 45,5%.".into()],
        };
        let reply = "Nhận xét:\n- Hà Nội dẫn đầu với **45,5%**.\n- Đà Nẵng đạt 777.000.\n- Tổng là 1.200.000, khá tốt.";
        assert_eq!(analysis.trusted_comments(reply), ["Hà Nội dẫn đầu với 45,5%.", "Tổng là 1.200.000, khá tốt."]);
        assert_eq!(analysis.trusted_comments("- Bịa 999"), analysis.facts);
    }

    /// Trước đây AI luôn được dặn về nhóm trống nên nhắc tới nó cả khi file điền đủ.
    #[test]
    fn mentions_blank_group_only_when_there_is_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sales.csv");
        let rows = "Branch,Revenue\nNorth,100\nSouth,250\nNorth,300\nSouth,50\n";
        for (extra, has_blanks) in [("", false), (",70\n", true)] {
            std::fs::write(&path, format!("{rows}{extra}")).unwrap();
            for (language, comment) in [
                (Language::En, "The \"(Blank)\" group needs checking."),
                (Language::Vi, "Nhóm \"(Trống)\" cần kiểm tra lại."),
            ] {
                let db = WorkbookDb::load(&path, language).unwrap();
                let analysis = compute(&db, "analyze the revenue").unwrap().unwrap();
                assert_eq!(analysis.has_blanks(), has_blanks);
                let messages = crate::llm::comment_messages(&analysis.prompt(), "x", has_blanks, language);
                assert_eq!(messages.iter().any(|m| mentions_blanks(&m.content)), has_blanks);
                let kept = analysis.trusted_comments(&format!("- North 400.\n- {comment}"));
                assert_eq!(kept.iter().any(|c| c == comment), has_blanks);
                assert!(kept.iter().any(|c| c == "North 400."));
            }
        }
    }

    #[test]
    fn keeps_only_answers_backed_by_the_table() {
        let table = "Chi nhánh | Doanh thu\nHà Nội | 1.200.000\nHuế | 300.000\n";
        let reply = "Hà Nội bán cao nhất với **1.200.000**.\n\n- Gấp 4 lần Huế.\nCả 2 chi nhánh đều có doanh thu trong tháng 12.\nCó ô trống.";
        assert_eq!(
            trusted_answer(reply, table, "chi nhánh nào cao nhất tháng 12", 2),
            ["Hà Nội bán cao nhất với 1.200.000.", "Cả 2 chi nhánh đều có doanh thu trong tháng 12."]
        );
    }

    #[test]
    fn drops_percentages_attached_to_the_wrong_period() {
        let analysis = Analysis {
            sheet: "S".into(),
            sections: vec![],
            language: Language::Vi,
            facts: vec![
                "Tháng 12/2026 tăng 18,1% so với tháng 11/2026.".into(),
                "Từ tháng 10/2026 đến tháng 12/2026, Tổng Doanh thu tăng 50,6%.".into(),
            ],
        };
        let wrong = "- Doanh thu tăng 18,1% từ tháng 10/2026 đến tháng 12/2026.";
        let vague = "- Doanh thu tăng 18,1% từ tháng 10 đến tháng 12/2026.";
        for reply in [wrong, vague, "- Revenue rose 18,1% from October 2026."] {
            assert_eq!(analysis.trusted_comments(reply), analysis.facts);
        }
        for right in ["Tháng 12/2026 tăng 18,1%, khá tốt.", "Từ 10/2026 đến 12/2026 doanh thu tăng 50,6%."] {
            assert_eq!(analysis.trusted_comments(&format!("- {right}\n{wrong}")), [right]);
        }
    }

    #[test]
    fn recognises_analysis_requests() {
        assert!(is_requested("phân tích và hiểu", &[]));
        assert!(is_requested("cho tao cái tong quan", &[]));
        assert!(is_requested("Analyze the revenue for me", &[]));
        assert!(!is_requested("Tổng doanh thu theo chi nhánh", &[]));
    }
}
