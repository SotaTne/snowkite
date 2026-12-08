//! Composable output infrastructure: Serde-backed JSON and [`ToMarkdown`]-backed Markdown.

pub mod json;
pub mod markdown;

pub use json::JsonFile;
pub use markdown::{join_sections, Align, MarkdownFile, MarkdownTable, ToMarkdown};
