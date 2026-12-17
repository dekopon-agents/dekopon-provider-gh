use crate::error::ProviderError;
use crate::{invalid_input, invalid_response};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Input {
    pub owner: String,
    pub repo: String,
    pub number: u32,
    #[serde(default)]
    pub patch: bool,
    #[serde(default)]
    pub name_only: bool,
    #[serde(default)]
    pub exclude: Vec<String>,
    #[serde(default, rename = "allowEscapeSequences")]
    pub _allow_escape_sequences: bool,
    #[serde(default, rename = "_cli")]
    pub _cli: Option<String>,
}

fn class_char(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Result<char, ProviderError> {
    match chars.next() {
        Some('\\') => chars.next().ok_or_else(invalid_input),
        Some('-' | ']') | None => Err(invalid_input()),
        Some(value) => Ok(value),
    }
}

fn pattern(value: &str) -> Result<regex::Regex, ProviderError> {
    if value.is_empty() || value.len() > 1024 || value.chars().any(char::is_control) {
        return Err(invalid_input());
    }
    let mut expression = String::from("\\A(?:");
    let mut chars = value.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '*' => expression.push_str("[^/]*"),
            '?' => expression.push_str("[^/]"),
            '\\' => expression.push_str(&regex::escape(
                &chars.next().ok_or_else(invalid_input)?.to_string(),
            )),
            '[' => {
                expression.push('[');
                if chars.peek() == Some(&'^') {
                    chars.next();
                    expression.push('^');
                }
                let mut count = 0;
                while chars.peek() != Some(&']') {
                    let lo = class_char(&mut chars)?;
                    expression.push_str(&regex::escape(&lo.to_string()));
                    if chars.peek() == Some(&'-') {
                        chars.next();
                        let hi = class_char(&mut chars)?;
                        if lo > hi {
                            return Err(invalid_input());
                        }
                        expression.push('-');
                        expression.push_str(&regex::escape(&hi.to_string()));
                    }
                    count += 1;
                }
                if count == 0 {
                    return Err(invalid_input());
                }
                chars.next();
                expression.push(']');
            }
            other => expression.push_str(&regex::escape(&other.to_string())),
        }
    }
    expression.push_str(")\\z");
    regex::Regex::new(&expression).map_err(|_| invalid_input())
}

pub(crate) fn patterns(values: &[String]) -> Result<Vec<regex::Regex>, ProviderError> {
    values.iter().map(|value| pattern(value)).collect()
}

fn header() -> Result<regex::Regex, ProviderError> {
    regex::Regex::new(r#"(?:^|\n)diff\s--git.*\s("?)b/(.*)"#).map_err(|_| invalid_response())
}

fn name(header: &regex::Regex, section: &str) -> Option<String> {
    header
        .captures(section)
        .map(|capture| format!("{}{}", &capture[1], &capture[2]).trim().to_owned())
}

fn unquote(text: &str) -> Option<(String, &str)> {
    let mut bytes = Vec::new();
    let mut rest = text.strip_prefix('"')?.bytes().enumerate();
    while let Some((index, byte)) = rest.next() {
        match byte {
            b'"' => {
                let path = String::from_utf8(bytes).ok()?;
                return Some((path, &text[index + 2..]));
            }
            b'\\' => {
                let (_, escape) = rest.next()?;
                bytes.push(match escape {
                    b'a' => 0x07,
                    b'b' => 0x08,
                    b't' => b'\t',
                    b'n' => b'\n',
                    b'v' => 0x0b,
                    b'f' => 0x0c,
                    b'r' => b'\r',
                    b'0'..=b'3' => {
                        let mut value = escape - b'0';
                        for _ in 0..2 {
                            let (_, digit) = rest.next()?;
                            if !(b'0'..=b'7').contains(&digit) {
                                return None;
                            }
                            value = value * 8 + (digit - b'0');
                        }
                        value
                    }
                    b'"' | b'\\' => escape,
                    _ => return None,
                });
            }
            other => bytes.push(other),
        }
    }
    None
}

fn label(text: &str, prefix: &str) -> Option<String> {
    let path = if text.starts_with('"') {
        match unquote(text)? {
            (path, "") => path,
            _ => return None,
        }
    } else {
        text.to_owned()
    };
    path.strip_prefix(prefix).map(str::to_owned)
}

fn header_path(names: &str) -> Option<String> {
    if names.starts_with('"') {
        let (_, rest) = unquote(names)?;
        return label(rest.strip_prefix(' ')?, "b/");
    }
    let length = names.len().checked_sub(5)?;
    let half = length / 2;
    let old = names.get(2..2 + half)?;
    (length % 2 == 0
        && names.starts_with("a/")
        && names.get(2 + half..5 + half) == Some(" b/")
        && names.get(5 + half..) == Some(old))
    .then(|| old.to_owned())
}

fn path(section: &str) -> Option<String> {
    let mut lines = section.lines();
    let names = lines.next()?.strip_prefix("diff --git ")?;
    let mut old = None;
    for line in lines {
        if line.starts_with("@@") || line.starts_with("diff --git ") {
            break;
        }
        if let Some(to) = line
            .strip_prefix("rename to ")
            .or_else(|| line.strip_prefix("copy to "))
        {
            return label(to, "");
        }
        if let Some(from) = line.strip_prefix("--- ") {
            old = Some(from);
        }
        if let Some(new) = line.strip_prefix("+++ ") {
            return match new {
                "/dev/null" => label(old?.strip_suffix('\t').unwrap_or(old?), "a/"),
                new => label(new.strip_suffix('\t').unwrap_or(new), "b/"),
            };
        }
    }
    header_path(names)
}

pub(crate) struct Section {
    pub path: Option<String>,
    pub text: String,
}

pub(crate) fn sections(
    text: &str,
    name_only: bool,
    patterns: &[regex::Regex],
) -> Result<Vec<Section>, ProviderError> {
    let header = header()?;
    let mut starts = text
        .match_indices("\ndiff --git ")
        .map(|(index, _)| index + 1)
        .collect::<Vec<_>>();
    if text.starts_with("diff --git ") {
        starts.insert(0, 0);
    }
    let mut preamble = &text[..starts.first().copied().unwrap_or(text.len())];
    let ends = starts.iter().skip(1).copied().chain([text.len()]);
    let mut output: Vec<Section> = Vec::new();
    for (start, end) in starts.iter().copied().zip(ends) {
        let section = &text[start..end];
        let name = name(&header, section);
        if let Some(name) = &name {
            let basename = name.rsplit('/').next().unwrap_or(name);
            if patterns
                .iter()
                .any(|pattern| pattern.is_match(name) || pattern.is_match(basename))
            {
                continue;
            }
        }
        let path = path(section);
        if name_only {
            if let Some(name) = name {
                output.push(Section {
                    path,
                    text: format!("{name}\n"),
                });
            }
        } else {
            output.push(Section {
                path,
                text: format!("{preamble}{section}"),
            });
            preamble = "";
        }
    }
    if !name_only && output.is_empty() && !preamble.is_empty() {
        output.push(Section {
            path: None,
            text: preamble.to_owned(),
        });
    }
    Ok(output)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Shown {
    Whole,
    Cut,
    Omitted,
}

#[derive(Debug, Serialize)]
pub(crate) struct File {
    pub path: Option<String>,
    pub bytes: usize,
    pub shown: Shown,
}

pub(crate) struct Cut {
    pub diff: String,
    pub files: Vec<File>,
}

pub(crate) fn cut(sections: Vec<Section>, max: usize) -> Cut {
    let mut diff = String::new();
    let mut files = Vec::new();
    let mut open = true;
    for (index, Section { path, text }) in sections.into_iter().enumerate() {
        let shown = if open && diff.len() + text.len() <= max {
            diff.push_str(&text);
            Shown::Whole
        } else if open && index == 0 {
            diff = crate::truncate_text(&text, max).0;
            open = false;
            Shown::Cut
        } else {
            open = false;
            Shown::Omitted
        };
        files.push(File {
            path,
            bytes: text.len(),
            shown,
        });
    }
    Cut { diff, files }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_section_whose_path_cannot_be_decoded_names_no_path_rather_than_a_guess() {
        for section in [
            "diff --git \"a/open \"b/open\n",
            "diff --git \"a/x\\9\" \"b/x\\9\"\n",
            "diff --git \"a/\\377\" \"b/\\377\"\n",
            "diff --git a/one b/two b/three\nnew mode 100755\n",
            "preamble without a header\n",
        ] {
            assert_eq!(super::path(section), None, "{section}");
        }
        assert_eq!(
            super::path("diff --git \"a/tab\\there\" \"b/tab\\there\"\nnew mode 100755\n"),
            Some("tab\there".to_owned())
        );
    }

    #[test]
    fn text_before_the_first_header_rides_with_the_first_kept_section_and_stands_alone_only_when_none_is_kept()
     {
        let preamble = "From 0 Mon Sep 17 00:00:00 2001\nSubject: x\n\n";
        let one = "diff --git a/one.md b/one.md\n+a\n\n";
        let two = "diff --git a/two.rs b/two.rs\n+b\n";
        let text = format!("{preamble}{one}{two}");
        let run = |exclude: &[&str], name_only: bool| {
            let patterns = super::patterns(
                &exclude
                    .iter()
                    .map(|value| (*value).to_owned())
                    .collect::<Vec<_>>(),
            )
            .expect("patterns");
            super::sections(&text, name_only, &patterns)
                .expect("sections")
                .into_iter()
                .map(|section| (section.path, section.text))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            run(&[], false),
            [
                (Some("one.md".to_owned()), format!("{preamble}{one}")),
                (Some("two.rs".to_owned()), two.to_owned()),
            ]
        );
        assert_eq!(
            run(&["*.md"], false),
            [(Some("two.rs".to_owned()), format!("{preamble}{two}"))]
        );
        assert_eq!(run(&["*.md", "*.rs"], false), [(None, preamble.to_owned())]);
        assert_eq!(
            run(&[], true),
            [
                (Some("one.md".to_owned()), "one.md\n".to_owned()),
                (Some("two.rs".to_owned()), "two.rs\n".to_owned()),
            ]
        );
        assert_eq!(run(&["*.md", "*.rs"], true), []);
    }
}
