//! What the server's resource manifests declare: dependencies and author.

use std::path::Path;

#[derive(Debug, PartialEq)]
enum Token {
    Ident(String),
    Str(String),
    Open,
    Close,
    Other,
}

fn long_bracket(chars: &[char], i: usize) -> Option<(usize, usize)> {
    if chars.get(i) != Some(&'[') {
        return None;
    }
    let mut j = i + 1;
    while chars.get(j) == Some(&'=') {
        j += 1;
    }
    (chars.get(j) == Some(&'[')).then_some((j - i - 1, j + 1))
}

fn skip_long(chars: &[char], from: usize, level: usize) -> (String, usize) {
    let close: Vec<char> = std::iter::once(']')
        .chain(std::iter::repeat_n('=', level))
        .chain(std::iter::once(']'))
        .collect();
    let mut i = from;
    while i < chars.len() {
        if chars[i..].starts_with(&close) {
            return (chars[from..i].iter().collect(), i + close.len());
        }
        i += 1;
    }
    (chars[from..].iter().collect(), chars.len())
}

fn tokens(text: &str) -> Vec<Token> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '-' && chars.get(i + 1) == Some(&'-') {
            if let Some((level, start)) = long_bracket(&chars, i + 2) {
                i = skip_long(&chars, start, level).1;
            } else {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
        } else if c == '\'' || c == '"' {
            let mut s = String::new();
            i += 1;
            while i < chars.len() && chars[i] != c && chars[i] != '\n' {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 1;
                }
                s.push(chars[i]);
                i += 1;
            }
            i += 1;
            out.push(Token::Str(s));
        } else if let Some((level, start)) = long_bracket(&chars, i) {
            let (s, next) = skip_long(&chars, start, level);
            out.push(Token::Str(s));
            i = next;
        } else if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            out.push(Token::Ident(chars[start..i].iter().collect()));
        } else {
            if !c.is_whitespace() {
                out.push(match c {
                    '{' => Token::Open,
                    '}' => Token::Close,
                    _ => Token::Other,
                });
            }
            i += 1;
        }
    }
    out
}

#[derive(Debug, Default, PartialEq)]
pub struct ManifestInfo {
    pub dependencies: Vec<String>,
    pub author: Option<String>,
}

pub fn parse(text: &str) -> ManifestInfo {
    let toks: Vec<Token> = tokens(text)
        .into_iter()
        .filter(|t| *t != Token::Other)
        .collect();
    let mut info = ManifestInfo::default();
    let mut i = 0;
    while i < toks.len() {
        if let Token::Ident(name) = &toks[i] {
            match (name.as_str(), toks.get(i + 1)) {
                ("dependency" | "dependencies", Some(Token::Str(s))) => {
                    info.dependencies.push(s.trim().to_string());
                    i += 1;
                }
                ("dependency" | "dependencies", Some(Token::Open)) => {
                    i += 2;
                    while i < toks.len() && toks[i] != Token::Close {
                        if let Token::Str(s) = &toks[i] {
                            info.dependencies.push(s.trim().to_string());
                        }
                        i += 1;
                    }
                }
                ("author", Some(Token::Str(s))) if info.author.is_none() => {
                    let s = s.trim();
                    if !s.is_empty() {
                        info.author = Some(s.to_string());
                    }
                    i += 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    info.dependencies.retain(|d| !d.is_empty());
    info.dependencies.dedup();
    info
}

/// The manifest of the resource in `dir` (`fxmanifest.lua`, or the older `__resource.lua`).
pub fn read(dir: &Path) -> ManifestInfo {
    ["fxmanifest.lua", "__resource.lua"]
        .iter()
        .find_map(|f| std::fs::read_to_string(dir.join(f)).ok())
        .map(|t| parse(&t))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_dependencies_and_author() {
        let text = r#"
fx_version 'cerulean'
game 'gta5'
author "Some One" -- the author
description 'x'
-- dependency 'commented'
--[[ dependency 'also commented' ]]
dependency 'oxmysql'
dependencies {
    '/server:5181',
    "ox_lib", -- trailing
    [[qb-core]],
}
dependency('es_extended')
"#;
        assert_eq!(
            parse(text),
            ManifestInfo {
                dependencies: vec![
                    "oxmysql".into(),
                    "/server:5181".into(),
                    "ox_lib".into(),
                    "qb-core".into(),
                    "es_extended".into()
                ],
                author: Some("Some One".into()),
            }
        );
    }

    #[test]
    fn empty_or_missing_manifest() {
        assert_eq!(parse("fx_version 'adamant'"), ManifestInfo::default());
        assert_eq!(
            read(Path::new("/nonexistent/paddock")),
            ManifestInfo::default()
        );
    }
}
