//! Builds `--test_filter` values for Java tests.
//!
//! Bazel only forwards the filter to the test runner (`TESTBRIDGE_TEST_ONLY`);
//! the runner decides what it means. Bazel's built-in JUnit 4 runner and the
//! common JUnit 5 runners (e.g. contrib_rules_jvm) treat it as a regular
//! expression searched in `fully.qualified.Class#method`.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterStyle {
    /// Anchored regex: `^com\.acme\.FooTest#testBar\b`.
    Regex,
    /// Plain `com.acme.FooTest#testBar` / `com.acme.FooTest`.
    Plain,
}

impl FilterStyle {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "regex" => Ok(Self::Regex),
            "plain" => Ok(Self::Plain),
            other => Err(format!(
                "unknown filter style '{other}' (expected 'regex' or 'plain')"
            )),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JavaTestSelector {
    pub package: Option<String>,
    pub outer_class: Option<String>,
    pub class: Option<String>,
    pub method: Option<String>,
}

impl JavaTestSelector {
    /// Binary class name, e.g. `com.acme.Outer$Inner`.
    pub fn binary_class_name(&self) -> Option<String> {
        let class = self.class.as_deref()?;
        let simple = match self.outer_class.as_deref() {
            Some(outer) => format!("{outer}${class}"),
            None => class.to_string(),
        };
        Some(match self.package.as_deref() {
            Some(pkg) => format!("{pkg}.{simple}"),
            None => simple,
        })
    }

    pub fn test_filter(&self, style: FilterStyle) -> Option<String> {
        let class = self.binary_class_name()?;
        Some(match (style, self.method.as_deref()) {
            (FilterStyle::Regex, Some(m)) => {
                format!("^{}#{}\\b", regex_escape(&class), regex_escape(m))
            }
            (FilterStyle::Regex, None) => format!("^{}#", regex_escape(&class)),
            (FilterStyle::Plain, Some(m)) => format!("{class}#{m}"),
            (FilterStyle::Plain, None) => class,
        })
    }
}

pub fn regex_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if "\\.^$|?*+()[]{}".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sel(
        pkg: Option<&str>,
        outer: Option<&str>,
        class: &str,
        method: Option<&str>,
    ) -> JavaTestSelector {
        JavaTestSelector {
            package: pkg.map(Into::into),
            outer_class: outer.map(Into::into),
            class: Some(class.into()),
            method: method.map(Into::into),
        }
    }

    #[test]
    fn method_regex() {
        let s = sel(Some("com.acme"), None, "FooTest", Some("testBar"));
        assert_eq!(
            s.test_filter(FilterStyle::Regex).unwrap(),
            r"^com\.acme\.FooTest#testBar\b"
        );
    }

    #[test]
    fn class_regex() {
        let s = sel(Some("com.acme"), None, "FooTest", None);
        assert_eq!(
            s.test_filter(FilterStyle::Regex).unwrap(),
            r"^com\.acme\.FooTest#"
        );
    }

    #[test]
    fn nested_class() {
        let s = sel(
            Some("com.acme"),
            Some("FooTest"),
            "WhenEmpty",
            Some("returnsNone"),
        );
        assert_eq!(s.binary_class_name().unwrap(), "com.acme.FooTest$WhenEmpty");
        assert_eq!(
            s.test_filter(FilterStyle::Regex).unwrap(),
            r"^com\.acme\.FooTest\$WhenEmpty#returnsNone\b"
        );
        assert_eq!(
            s.test_filter(FilterStyle::Plain).unwrap(),
            "com.acme.FooTest$WhenEmpty#returnsNone"
        );
    }

    #[test]
    fn default_package() {
        let s = sel(None, None, "FooTest", None);
        assert_eq!(s.test_filter(FilterStyle::Plain).unwrap(), "FooTest");
    }

    #[test]
    fn no_class_no_filter() {
        assert_eq!(
            JavaTestSelector::default().test_filter(FilterStyle::Regex),
            None
        );
    }

    /// The word boundary keeps `testBar` from matching `testBarBaz` while still
    /// matching parameterized variants like `testBar[0]` or `testBar(int)`.
    #[test]
    fn boundary_semantics() {
        let f = sel(Some("a"), None, "T", Some("testBar"))
            .test_filter(FilterStyle::Regex)
            .unwrap();
        assert!(f.ends_with(r"testBar\b"));
    }
}
