//! The export dialog's model: the choices, what they make, and what is wrong with them. Plain
//! data, so every rule is tested without a window.

use std::path::{Path, PathBuf};

use sextant_core::results::{CsvOptions, ExportFormat, InsertOptions, JsonStyle};

/// The most rows one `INSERT` statement may hold.
pub const MAX_BATCH_ROWS: usize = 100_000;

/// The extensions of the export formats, which a new format replaces in the file name.
const EXTENSIONS: [&str; 4] = ["csv", "json", "jsonl", "sql"];

/// The kinds of file an export writes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FormatKind {
    /// CSV.
    #[default]
    Csv,
    /// JSON.
    Json,
    /// SQL `INSERT` statements.
    Insert,
}

impl FormatKind {
    /// Every kind, in the order the dialog offers them.
    pub const ALL: [FormatKind; 3] = [FormatKind::Csv, FormatKind::Json, FormatKind::Insert];
}

/// Which rows an export writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExportRows {
    /// The rows fetched into the grid, in the order shown, with its filter.
    Fetched,
    /// Every row of the query, which runs again and streams to the file.
    All,
}

/// The choices an export remembers for the next one, while the app runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportChoices {
    /// The kind of file.
    pub kind: FormatKind,
    /// How CSV is written.
    pub csv: CsvOptions,
    /// How JSON is laid out.
    pub json: JsonStyle,
    /// Rows per `INSERT` statement.
    pub batch_rows: usize,
    /// The folder of the last export.
    pub directory: Option<PathBuf>,
}

impl Default for ExportChoices {
    fn default() -> Self {
        ExportChoices {
            kind: FormatKind::Csv,
            csv: CsvOptions::default(),
            json: JsonStyle::Array,
            batch_rows: InsertOptions::DEFAULT_BATCH_ROWS,
            directory: None,
        }
    }
}

/// What the dialog knows about the result it exports.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResultInfo {
    /// How many rows the grid shows, after its filter.
    pub shown: usize,
    /// Whether a filter hides some fetched rows.
    pub filtered: bool,
    /// Whether every row of the result was fetched.
    pub complete: bool,
    /// Whether more rows may still come: the result streams or waits at the fetch limit.
    pub open: bool,
    /// Whether the statement may run again to export all its rows: it only reads.
    pub can_rerun: bool,
    /// The table the statement reads, as written, if it reads one.
    pub table: Option<String>,
}

/// What is wrong with the choices.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExportProblem {
    /// No file is chosen.
    NoFile,
    /// `INSERT` statements need a table name.
    NoTable,
    /// The rows per `INSERT` are not a number from 1 to [`MAX_BATCH_ROWS`].
    BadBatchRows,
}

/// An export to start: what to write, where, and which rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportRequest {
    /// The format and its options.
    pub format: ExportFormat,
    /// The file to write. An existing file is replaced.
    pub path: PathBuf,
    /// Which rows.
    pub rows: ExportRows,
}

/// The export dialog's state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportForm {
    info: ResultInfo,
    kind: FormatKind,
    csv: CsvOptions,
    json: JsonStyle,
    table: String,
    batch_rows: String,
    rows: ExportRows,
    path: String,
}

impl ExportForm {
    /// The form for a result described by `info`, starting from the last export's `choices`.
    /// The file is `file_stem` with the format's extension, in the last export's folder or
    /// else `home`. All rows are chosen when more rows are waiting and the query may run again.
    pub fn new(
        info: ResultInfo,
        choices: &ExportChoices,
        file_stem: &str,
        home: Option<&Path>,
    ) -> ExportForm {
        let rows = if info.open && info.can_rerun {
            ExportRows::All
        } else {
            ExportRows::Fetched
        };
        let mut form = ExportForm {
            table: info.table.clone().unwrap_or_default(),
            info,
            kind: choices.kind,
            csv: choices.csv,
            json: choices.json,
            batch_rows: choices.batch_rows.to_string(),
            rows,
            path: String::new(),
        };
        let file = format!("{}.{}", file_name_safe(file_stem), form.extension());
        let directory = choices.directory.as_deref().or(home);
        form.path = match directory {
            Some(directory) => directory.join(file).to_string_lossy().into_owned(),
            None => file,
        };
        form
    }

    /// What the dialog knows about the result.
    pub fn info(&self) -> &ResultInfo {
        &self.info
    }

    /// The kind of file.
    pub fn kind(&self) -> FormatKind {
        self.kind
    }

    /// Chooses the kind of file. The file name's extension follows, if it is an export's.
    pub fn set_kind(&mut self, kind: FormatKind) {
        self.kind = kind;
        self.update_extension();
    }

    /// How CSV is written.
    pub fn csv(&self) -> CsvOptions {
        self.csv
    }

    /// Sets how CSV is written.
    pub fn set_csv(&mut self, csv: CsvOptions) {
        self.csv = csv;
    }

    /// How JSON is laid out.
    pub fn json(&self) -> JsonStyle {
        self.json
    }

    /// Sets how JSON is laid out. The file name's extension follows: `.json` or `.jsonl`.
    pub fn set_json(&mut self, json: JsonStyle) {
        self.json = json;
        self.update_extension();
    }

    /// The table `INSERT` statements insert into, as typed.
    pub fn table(&self) -> &str {
        &self.table
    }

    /// Sets the table `INSERT` statements insert into.
    pub fn set_table(&mut self, table: &str) {
        self.table = table.to_owned();
    }

    /// The rows per `INSERT` statement, as typed.
    pub fn batch_rows(&self) -> &str {
        &self.batch_rows
    }

    /// Sets the rows per `INSERT` statement.
    pub fn set_batch_rows(&mut self, batch_rows: &str) {
        self.batch_rows = batch_rows.to_owned();
    }

    /// Which rows are exported.
    pub fn rows(&self) -> ExportRows {
        self.rows
    }

    /// Chooses which rows are exported. All rows only when the query may run again.
    pub fn set_rows(&mut self, rows: ExportRows) {
        if rows == ExportRows::Fetched || self.info.can_rerun {
            self.rows = rows;
        }
    }

    /// Whether the dialog offers a choice of rows: when some rows were not fetched.
    pub fn offers_rows(&self) -> bool {
        !self.info.complete
    }

    /// The file, as typed.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Sets the file.
    pub fn set_path(&mut self, path: &str) {
        self.path = path.to_owned();
    }

    /// The extension of the chosen format.
    pub fn extension(&self) -> &'static str {
        match (self.kind, self.json) {
            (FormatKind::Csv, _) => "csv",
            (FormatKind::Json, JsonStyle::Array) => "json",
            (FormatKind::Json, JsonStyle::Lines) => "jsonl",
            (FormatKind::Insert, _) => "sql",
        }
    }

    fn update_extension(&mut self) {
        let path = Path::new(&self.path);
        let is_export = path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                EXTENSIONS
                    .iter()
                    .any(|known| known.eq_ignore_ascii_case(extension))
            });
        if is_export {
            self.path = path
                .with_extension(self.extension())
                .to_string_lossy()
                .into_owned();
        }
    }

    fn batch_rows_number(&self) -> Option<usize> {
        self.batch_rows
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|rows| (1..=MAX_BATCH_ROWS).contains(rows))
    }

    /// What is wrong with the choices, in the order the dialog shows the fields.
    pub fn problems(&self) -> Vec<ExportProblem> {
        let mut problems = Vec::new();
        if self.kind == FormatKind::Insert {
            if self.table.trim().is_empty() {
                problems.push(ExportProblem::NoTable);
            }
            if self.batch_rows_number().is_none() {
                problems.push(ExportProblem::BadBatchRows);
            }
        }
        if self.path.trim().is_empty() {
            problems.push(ExportProblem::NoFile);
        }
        problems
    }

    /// The export to start, or the first problem that stops it.
    pub fn request(&self) -> Result<ExportRequest, ExportProblem> {
        if let Some(problem) = self.problems().first() {
            return Err(*problem);
        }
        let format = match self.kind {
            FormatKind::Csv => ExportFormat::Csv(self.csv),
            FormatKind::Json => ExportFormat::Json(self.json),
            FormatKind::Insert => ExportFormat::Insert(InsertOptions {
                table: self.table.trim().to_owned(),
                batch_rows: self.batch_rows_number().unwrap_or(1),
            }),
        };
        let rows = if self.info.complete {
            ExportRows::Fetched
        } else {
            self.rows
        };
        Ok(ExportRequest {
            format,
            path: PathBuf::from(self.path.trim()),
            rows,
        })
    }

    /// The choices to remember for the next export, which went to `path`.
    pub fn choices(&self, path: &Path) -> ExportChoices {
        ExportChoices {
            kind: self.kind,
            csv: self.csv,
            json: self.json,
            batch_rows: self
                .batch_rows_number()
                .unwrap_or(InsertOptions::DEFAULT_BATCH_ROWS),
            directory: path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map(Path::to_path_buf),
        }
    }
}

/// The file name a table's name suggests: its last part, without quotes, with the characters
/// file systems refuse replaced.
pub fn file_stem_for_table(table: &str) -> String {
    let last = table.rsplit('.').next().unwrap_or(table).trim();
    let unquoted = match last
        .strip_prefix('"')
        .and_then(|name| name.strip_suffix('"'))
    {
        Some(name) => name.replace("\"\"", "\""),
        None => last.to_lowercase(),
    };
    file_name_safe(&unquoted)
}

/// `name` with the characters file systems refuse in a name replaced by `_`.
fn file_name_safe(name: &str) -> String {
    let safe: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = safe.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if trimmed.is_empty() {
        "_".to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sextant_core::results::CsvDelimiter;

    fn info() -> ResultInfo {
        ResultInfo {
            shown: 10,
            filtered: false,
            complete: false,
            open: true,
            can_rerun: true,
            table: Some("public.orders".into()),
        }
    }

    fn form(info: ResultInfo) -> ExportForm {
        ExportForm::new(
            info,
            &ExportChoices::default(),
            "orders",
            Some(Path::new("/home/user")),
        )
    }

    #[test]
    fn a_new_form_starts_from_the_last_choices_in_the_home_folder() {
        let form = form(info());
        assert_eq!(form.kind(), FormatKind::Csv);
        assert_eq!(form.csv(), CsvOptions::default());
        assert_eq!(form.json(), JsonStyle::Array);
        assert_eq!(form.batch_rows(), "100");
        assert_eq!(form.table(), "public.orders");
        assert_eq!(
            form.path(),
            Path::new("/home/user").join("orders.csv").to_str().unwrap()
        );
        assert_eq!(
            form.rows(),
            ExportRows::All,
            "more rows wait, and the query may run again"
        );
        assert!(form.offers_rows());
        assert_eq!(form.info(), &info());

        let choices = ExportChoices {
            kind: FormatKind::Json,
            json: JsonStyle::Lines,
            directory: Some(PathBuf::from("/data")),
            ..ExportChoices::default()
        };
        let again = ExportForm::new(info(), &choices, "x", None);
        assert_eq!(again.kind(), FormatKind::Json);
        assert_eq!(
            again.path(),
            Path::new("/data").join("x.jsonl").to_str().unwrap()
        );
        let nowhere = ExportForm::new(info(), &ExportChoices::default(), "x", None);
        assert_eq!(nowhere.path(), "x.csv");
    }

    #[test]
    fn only_fetched_rows_when_the_query_may_not_run_again() {
        let mut form = form(ResultInfo {
            can_rerun: false,
            ..info()
        });
        assert_eq!(form.rows(), ExportRows::Fetched);
        form.set_rows(ExportRows::All);
        assert_eq!(form.rows(), ExportRows::Fetched, "all rows is not offered");

        let mut canceled = self::form(ResultInfo {
            open: false,
            ..info()
        });
        assert_eq!(
            canceled.rows(),
            ExportRows::Fetched,
            "nothing more is waiting"
        );
        canceled.set_rows(ExportRows::All);
        assert_eq!(canceled.rows(), ExportRows::All);
        canceled.set_rows(ExportRows::Fetched);
        assert_eq!(canceled.rows(), ExportRows::Fetched);
    }

    #[test]
    fn a_complete_result_exports_its_rows_without_asking() {
        let mut form = form(ResultInfo {
            complete: true,
            open: false,
            ..info()
        });
        assert!(!form.offers_rows());
        form.set_rows(ExportRows::All);
        assert_eq!(form.request().unwrap().rows, ExportRows::Fetched);
    }

    #[test]
    fn the_extension_follows_the_format() {
        let mut form = form(info());
        form.set_kind(FormatKind::Json);
        assert!(form.path().ends_with("orders.json"));
        form.set_json(JsonStyle::Lines);
        assert!(form.path().ends_with("orders.jsonl"));
        form.set_kind(FormatKind::Insert);
        assert!(form.path().ends_with("orders.sql"));
        form.set_kind(FormatKind::Csv);
        assert!(form.path().ends_with("orders.csv"));
        // A name of the user's own keeps its extension.
        form.set_path("/tmp/report.txt");
        form.set_kind(FormatKind::Json);
        assert_eq!(form.path(), "/tmp/report.txt");
        form.set_path("/tmp/REPORT.CSV");
        form.set_kind(FormatKind::Insert);
        assert_eq!(form.path(), "/tmp/REPORT.sql");
    }

    #[test]
    fn requests_carry_the_options_of_the_chosen_format() {
        let mut form = form(info());
        let csv = CsvOptions {
            delimiter: CsvDelimiter::Semicolon,
            header: false,
        };
        form.set_csv(csv);
        form.set_path("  /tmp/out.csv ");
        assert_eq!(
            form.request(),
            Ok(ExportRequest {
                format: ExportFormat::Csv(csv),
                path: PathBuf::from("/tmp/out.csv"),
                rows: ExportRows::All,
            })
        );
        form.set_kind(FormatKind::Json);
        form.set_json(JsonStyle::Lines);
        assert_eq!(
            form.request().unwrap().format,
            ExportFormat::Json(JsonStyle::Lines)
        );
        form.set_kind(FormatKind::Insert);
        form.set_table(" sales.\"Orders\" ");
        form.set_batch_rows(" 500 ");
        assert_eq!(
            form.request().unwrap().format,
            ExportFormat::Insert(InsertOptions {
                table: "sales.\"Orders\"".into(),
                batch_rows: 500,
            })
        );
        let choices = form.choices(Path::new("/tmp/out.sql"));
        assert_eq!(choices.kind, FormatKind::Insert);
        assert_eq!(choices.csv, csv);
        assert_eq!(choices.json, JsonStyle::Lines);
        assert_eq!(choices.batch_rows, 500);
        assert_eq!(choices.directory, Some(PathBuf::from("/tmp")));
        assert_eq!(form.choices(Path::new("out.sql")).directory, None);
    }

    #[test]
    fn problems_name_what_is_missing() {
        let mut form = form(ResultInfo {
            table: None,
            ..info()
        });
        assert!(form.problems().is_empty(), "CSV needs no table");
        form.set_kind(FormatKind::Insert);
        assert_eq!(form.problems(), [ExportProblem::NoTable]);
        form.set_table("t");
        for bad in ["", "0", "-1", "ten", "100001"] {
            form.set_batch_rows(bad);
            assert_eq!(form.request(), Err(ExportProblem::BadBatchRows), "{bad}");
        }
        assert_eq!(form.choices(Path::new("/x")).batch_rows, 100);
        form.set_batch_rows("100000");
        form.set_path(" ");
        assert_eq!(form.problems(), [ExportProblem::NoFile]);
        form.set_path("/tmp/t.sql");
        assert!(form.request().is_ok());
    }

    #[test]
    fn table_names_make_file_names() {
        assert_eq!(file_stem_for_table("orders"), "orders");
        assert_eq!(file_stem_for_table("Public.Orders"), "orders");
        assert_eq!(
            file_stem_for_table("sales.\"Order \"\"Items\"\"\""),
            "Order _Items_"
        );
        assert_eq!(file_stem_for_table("\"a/b:c\""), "a_b_c");
        assert_eq!(file_stem_for_table("\"..\""), "_");
        assert_eq!(file_name_safe(" tab\there "), "tab_here");
    }
}
