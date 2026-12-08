//! Composable Markdown primitives (`ToMarkdown`, `MarkdownTable`, `MarkdownFile`).

use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::PathBuf;

use crate::infra::fs as xfs;

/// Types that can render themselves as GitHub-flavored Markdown fragments or documents.
pub trait ToMarkdown {
    fn to_markdown(&self) -> String;
}

impl<T: ToMarkdown> ToMarkdown for Option<T> {
    fn to_markdown(&self) -> String {
        self.as_ref()
            .map_or_else(String::new, ToMarkdown::to_markdown)
    }
}

/// Join non-blank Markdown sections with double newlines (`\n\n`).
pub fn join_sections<I, S>(sections: I) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    sections
        .into_iter()
        .map(|s| s.as_ref().trim_end_matches('\n').to_string())
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Column alignment for [`MarkdownTable`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Right,
}

/// Structured GitHub-flavored Markdown table builder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownTable {
    columns: Vec<(String, Align)>,
    rows: Vec<Vec<String>>,
}

impl MarkdownTable {
    pub fn new(columns: &[(&str, Align)]) -> Self {
        Self {
            columns: columns
                .iter()
                .map(|&(name, align)| (name.to_string(), align))
                .collect(),
            rows: Vec::new(),
        }
    }

    pub fn push_row<I, S>(&mut self, cells: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.rows.push(cells.into_iter().map(Into::into).collect());
    }
}

impl ToMarkdown for MarkdownTable {
    fn to_markdown(&self) -> String {
        let mut out = String::new();
        write_table_row(&mut out, self.columns.iter().map(|(h, _)| h.as_str()));
        out.push('\n');
        write_table_row(
            &mut out,
            self.columns.iter().map(|(_, align)| match align {
                Align::Left => "---",
                Align::Right => "---:",
            }),
        );
        for row in &self.rows {
            out.push('\n');
            write_table_row(&mut out, row.iter().map(String::as_str));
        }
        out
    }
}

fn write_table_row<'a, I>(out: &mut String, cells: I)
where
    I: IntoIterator<Item = &'a str>,
{
    out.push('|');
    for cell in cells {
        let _ = write!(out, " {cell} |");
    }
}

/// Typed Markdown file writer backed by [`ToMarkdown`].
#[derive(Debug, Clone)]
pub struct MarkdownFile {
    path: PathBuf,
    append: bool,
}

impl MarkdownFile {
    pub fn new(path: impl Into<PathBuf>, append: bool) -> Self {
        Self {
            path: path.into(),
            append,
        }
    }

    pub fn write<T: ToMarkdown>(&self, data: &T) -> Result<(), String> {
        xfs::ensure_parent_dir(&self.path)?;
        let mut body = data.to_markdown();
        if !body.ends_with('\n') {
            body.push('\n');
        }
        if self.append {
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
                .map_err(|e| format!("failed to open {} for append: {e}", self.path.display()))?;
            file.write_all(body.as_bytes())
                .map_err(|e| format!("failed to append {}: {e}", self.path.display()))
        } else {
            fs::write(&self.path, body)
                .map_err(|e| format!("failed to write {}: {e}", self.path.display()))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    static NEXT_TMP_ID: AtomicUsize = AtomicUsize::new(0);

    struct SampleItem {
        count: usize,
        label: &'static str,
    }

    impl ToMarkdown for SampleItem {
        fn to_markdown(&self) -> String {
            format!("{}={}", self.label, self.count)
        }
    }

    #[test]
    fn markdown_file_writes_and_appends_via_trait() {
        let seq = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("snowkite-md-test-{}-{seq}", std::process::id()));
        let path = dir.join("nested/summary.md");

        MarkdownFile::new(&path, false)
            .write(&SampleItem {
                count: 1,
                label: "first",
            })
            .unwrap();
        MarkdownFile::new(&path, true)
            .write(&SampleItem {
                count: 2,
                label: "second",
            })
            .unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert_eq!(content, "first=1\nsecond=2\n");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn markdown_table_renders_aligned_gfm_table() {
        let mut table = MarkdownTable::new(&[("Name", Align::Left), ("Count", Align::Right)]);
        table.push_row(["dom", "12"]);
        table.push_row(["xhr", "5"]);

        assert_eq!(
            table.to_markdown(),
            "| Name | Count |\n| --- | ---: |\n| dom | 12 |\n| xhr | 5 |"
        );
    }

    #[test]
    fn join_sections_skips_blank_sections() {
        let joined = join_sections(["# Title", "", "   ", "Body\n"]);
        assert_eq!(joined, "# Title\n\nBody");

        let some_val = Some(SampleItem {
            count: 3,
            label: "ok",
        });
        let none_val: Option<SampleItem> = None;
        assert_eq!(some_val.to_markdown(), "ok=3");
        assert_eq!(none_val.to_markdown(), "");
    }
}
