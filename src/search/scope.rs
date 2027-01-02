//! A search override lives in the input only. Incomplete overrides never fall
//! through to the configured roots, even while typing a quoted directory.
use super::{Mode, Query};
use std::path::PathBuf;

#[derive(Debug, PartialEq)]
pub struct Scope<'a> {
    pub root: PathBuf,
    pub term: &'a str,
}

pub(super) fn has_prefix(text: &str) -> bool {
    text.split_whitespace()
        .next()
        .is_some_and(|s| s.eq_ignore_ascii_case("/path"))
}

impl Query {
    pub fn has_scope(&self) -> bool {
        matches!(self.mode, Mode::Files | Mode::Content) && has_prefix(&self.text)
    }

    pub fn scope(&self) -> Result<Option<Scope<'_>>, &'static str> {
        if !self.has_scope() {
            return Ok(None);
        }
        let mut chars = self.text.trim_start()["/path".len()..].trim_start().chars();
        let quote = chars.clone().next().filter(|c| matches!(c, '"' | '\''));
        if quote.is_some() {
            chars.next();
        }
        let mut root = String::new();
        let mut closed = quote.is_none();
        while let Some(c) = chars.next() {
            if Some(c) == quote {
                closed = true;
                if chars
                    .clone()
                    .next()
                    .is_some_and(|next| !next.is_whitespace())
                {
                    return Err("目录后请加空格，再输入关键词");
                }
                break;
            }
            if c.is_whitespace() && quote.is_none() {
                break;
            }
            if c == '\\'
                && chars
                    .clone()
                    .next()
                    .is_some_and(|n| n.is_whitespace() || matches!(n, '\\' | '"' | '\''))
            {
                root.push(chars.next().unwrap());
            } else {
                root.push(c);
            }
        }
        if !closed {
            return Err("请输入完整的目录并补上引号");
        }
        if root.is_empty() {
            return Err("在 /path 后输入目录和关键词");
        }
        if root.starts_with('~') && root != "~" && !root.starts_with("~/") {
            return Err("主目录请使用 ~ 或 ~/目录");
        }
        let root = PathBuf::from(root);
        let root = if root.is_absolute() {
            root
        } else {
            // A Finder-launched app can have '/' as its working directory.
            dirs::home_dir()
                .ok_or("无法定位主目录，请使用绝对路径")?
                .join(root.strip_prefix("~").unwrap_or(&root))
        };
        Ok(Some(Scope {
            root,
            term: chars.as_str().trim(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    proptest::proptest! {
        #[test]
        fn public_query_scope_ignores_leading_unicode_space(
            spaces in "[ \t　\u{00a0}]{0,6}", path in "[a-z设计]{1,12}",
            term in "[0-9a-z 中]{1,20}", content in proptest::bool::ANY
        ) {
            let mode = if content { Mode::Content } else { Mode::Files };
            let q = Query {
                mode,
                text: format!(r#"{spaces}/pAtH "/tmp/{path} x" {term}"#),
            };
            let parsed = Query::parse(&format!("{}{}", mode.prefix(), q.text));
            proptest::prop_assert_eq!(q.scope(), parsed.scope());
        }
    }

    #[test]
    fn scoped_terms_preserve_spaces_and_support_absolute_home_and_relative_paths() {
        for prefix in ["/f ", "/c ", ""] {
            let q = Query::parse(&format!(r#"{prefix}/path "/tmp/设计 稿"  Some  text "#));
            assert_eq!(
                q.mode,
                if prefix == "/c " {
                    Mode::Content
                } else {
                    Mode::Files
                }
            );
            assert_eq!(
                q.scope().unwrap().unwrap(),
                Scope {
                    root: "/tmp/设计 稿".into(),
                    term: "Some  text"
                }
            );
        }
        for root in [r"~/My\ Files", "'My Files'", r#""~/My Files""#] {
            let q = Query::parse(&format!("/c /PATH {root}\t关键词"));
            let scope = q.scope().unwrap().unwrap();
            assert_eq!(scope.root, dirs::home_dir().unwrap().join("My Files"));
            assert_eq!(scope.term, "关键词");
        }
        for invalid in [
            "/f /path",
            "/c /path '",
            "/path \"\" name",
            "/path 'foo'bar",
            "/path ~other",
        ] {
            assert!(Query::parse(invalid).scope().is_err(), "{invalid}");
        }
        for literal in [
            "/c /pathname x",
            "/c x /path dir",
            "/clip /path 123",
            "/path/to/file",
        ] {
            assert!(Query::parse(literal).scope().unwrap().is_none());
        }
    }
}
