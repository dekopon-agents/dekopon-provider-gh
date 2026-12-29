use std::io::Write;

use jaq_core::{
    Compiler, Ctx, Vars,
    data::JustLut,
    load::{self, Arena, File, Loader},
    native::{bome, run, v},
};
use jaq_json::{Error, Num, Val, ValR};
use serde::{Serialize, Serializer, ser::Error as _};
use serde_json::{Value, value::RawValue};

use crate::{ProviderError, ids};

pub(crate) struct Filter(jaq_core::Filter<JustLut<Val>>);

struct Json<'a>(&'a Val, usize);

impl Serialize for Json<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Self(value, depth) = *self;
        if depth > 128 {
            return Err(S::Error::custom("jq result nested deeper than 128 levels"));
        }
        let nested = |value| Json(value, depth + 1);
        match value {
            Val::Null => serializer.serialize_unit(),
            Val::Bool(flag) => serializer.serialize_bool(*flag),
            Val::Num(Num::Int(n)) => n.serialize(serializer),
            Val::Num(Num::Float(n)) if !n.is_finite() => {
                Err(S::Error::custom(format_args!("{value} has no JSON form")))
            }
            Val::Num(Num::Float(n))
                if n.fract() != 0.0 || n.abs() > 1e17 || (*n == 0.0 && n.is_sign_negative()) =>
            {
                serializer.serialize_f64(*n)
            }
            Val::Num(number) => {
                let text = match number {
                    Num::Float(n) => n.to_string(),
                    _ => number.to_string(),
                };
                serde_json::from_str::<&RawValue>(&text)
                    .map_err(S::Error::custom)?
                    .serialize(serializer)
            }
            Val::TStr(text) => serializer.serialize_str(&String::from_utf8_lossy(text)),
            Val::BStr(_) => Err(S::Error::custom("a byte string has no JSON form")),
            Val::Arr(items) => serializer.collect_seq(items.iter().map(nested)),
            Val::Obj(fields) => {
                use serde::ser::SerializeMap;
                let mut map = serializer.serialize_map(Some(fields.len()))?;
                for (key, value) in fields.iter() {
                    let Val::TStr(key) = key else {
                        return Err(S::Error::custom("JSON object keys must be strings"));
                    };
                    map.serialize_entry(&String::from_utf8_lossy(key), &nested(value))?;
                }
                map.end()
            }
        }
    }
}

enum RowFormat {
    Csv,
    Tsv,
}

impl RowFormat {
    fn format(&self, value: Val) -> ValR {
        let Val::Arr(fields) = value else {
            return Err(Error::typ(value, "an array"));
        };
        let (separator, field_type) = match self {
            Self::Csv => (',', "a CSV field"),
            Self::Tsv => ('\t', "a TSV field"),
        };
        let mut row = String::new();
        for (index, field) in fields.iter().enumerate() {
            if index != 0 {
                row.push(separator);
            }
            match field {
                Val::Null => {}
                Val::Num(_) | Val::Bool(_) => {
                    row.push_str(&serde_json::to_string(&Json(field, 0)).map_err(Error::str)?);
                }
                Val::TStr(bytes) => self.push_string(&mut row, &String::from_utf8_lossy(bytes)),
                _ => return Err(Error::typ(field.clone(), field_type)),
            }
        }
        Ok(row.into())
    }

    fn push_string(&self, row: &mut String, text: &str) {
        match self {
            Self::Csv => {
                row.push('"');
                row.push_str(&text.replace('"', "\"\""));
                row.push('"');
            }
            Self::Tsv => {
                for ch in text.chars() {
                    match ch {
                        '\\' => row.push_str("\\\\"),
                        '\t' => row.push_str("\\t"),
                        '\r' => row.push_str("\\r"),
                        '\n' => row.push_str("\\n"),
                        ch => row.push(ch),
                    }
                }
            }
        }
    }
}

fn syntax(code: &str, token: &str, reason: impl std::fmt::Display) -> ProviderError {
    let offset = load::span(code, token).start;
    ProviderError::new(
        "usage",
        format!("failed to parse jq expression at byte {offset} near {token:?}: {reason}"),
    )
}

fn load_error(errors: load::Errors<&str, ()>) -> ProviderError {
    for (file, error) in errors {
        let detail = match error {
            load::Error::Lex(entries) => entries.into_iter().next().map(|(expected, found)| {
                let reason = match expected {
                    load::lex::Expect::Delim(open) => format!("unclosed {open:?}"),
                    _ => format!("expected {}", expected.as_str()),
                };
                (found, reason)
            }),
            load::Error::Parse(entries) => entries
                .into_iter()
                .next()
                .map(|(expected, found)| (found, format!("expected {}", expected.as_str()))),
            load::Error::Io(entries) => entries.into_iter().next(),
        };
        if let Some((token, reason)) = detail {
            return syntax(file.code, token, reason);
        }
    }
    ProviderError::new("usage", "failed to parse jq expression")
}

impl Filter {
    pub(crate) fn compile(code: &str) -> Result<Self, ProviderError> {
        let defs = jaq_core::defs()
            .chain(jaq_std::defs())
            .chain(jaq_json::defs());
        let arena = Arena::default();
        let modules = Loader::new(defs)
            .load(&arena, File { code, path: () })
            .map_err(load_error)?;
        load::import(&modules, |_| Err("file imports are not supported".into()))
            .map_err(load_error)?;
        let funs = jaq_core::funs()
            .chain(jaq_std::funs().filter(|(name, ..)| !matches!(*name, "env" | "now")))
            .chain(jaq_json::funs())
            .chain([
                run(("@csv", v(0), |cv| bome(RowFormat::Csv.format(cv.1)))),
                run(("@tsv", v(0), |cv| bome(RowFormat::Tsv.format(cv.1)))),
            ]);
        Compiler::default()
            .with_funs(funs)
            .compile(modules)
            .map(Self)
            .map_err(|errors| {
                for (file, entries) in errors {
                    if let Some((symbol, kind)) = entries.first() {
                        return syntax(
                            file.code,
                            symbol,
                            format_args!("undefined {}", kind.as_str()),
                        );
                    }
                }
                syntax(code, code, "invalid expression")
            })
    }

    pub(crate) fn apply(
        &self,
        bytes: &[u8],
        mutation: bool,
        out: &mut dyn Write,
    ) -> Result<(), ProviderError> {
        let input = jaq_json::read::parse_single(bytes)
            .map_err(|error| ProviderError::jq(error, mutation))?;
        let ctx = Ctx::<JustLut<Val>>::new(&self.0.lut, Vars::new([]));
        for result in self.0.id.run((ctx, input)) {
            let value = result.map_err(|exn| {
                let reason = match exn.get_err() {
                    Ok(error) => error.to_string(),
                    Err(exn) => match exn.get_halt() {
                        Ok(code) => format!("halt({code}) is not supported"),
                        Err(_) => "unexpected control flow".into(),
                    },
                };
                ProviderError::jq(reason, mutation)
            })?;
            match value {
                Val::Null => Ok(()),
                Val::TStr(text) => out.write_all(String::from_utf8_lossy(&text).as_bytes()),
                value => {
                    let json = serde_json::to_vec(&Json(&value, 0))
                        .map_err(|error| ProviderError::jq(error, mutation))?;
                    out.write_all(&json)
                }
            }
            .and_then(|()| writeln!(out))
            .map_err(|error| ProviderError::jq(error, mutation))?;
        }
        Ok(())
    }
}

pub(crate) fn command(
    id: &str,
    mut input: Value,
    out: &mut dyn Write,
    run: impl FnOnce(Value, &mut dyn Write) -> Result<(), ProviderError>,
) -> Result<(), ProviderError> {
    let Some(expr) = input.as_object_mut().and_then(|obj| obj.remove("_cliJq")) else {
        return run(input, out);
    };
    let filter = Filter::compile(expr.as_str().ok_or_else(crate::invalid_input)?)?;
    let fields = input["_cliOutput"].as_str().map(str::to_owned);
    let mut bytes = Vec::new();
    if let Err(error) = run(input, &mut bytes) {
        return Err(match out.write_all(&bytes) {
            Ok(()) => error,
            Err(cause) => error.with_context(cause.to_string()),
        });
    }
    if matches!(
        id,
        ids::RUN_LIST | ids::RUN_READ | ids::WORKFLOW_LIST | ids::CACHE_LIST
    ) {
        let mut value: Value = crate::decode(&bytes)?;
        let fields = fields.as_deref().ok_or_else(crate::invalid_input)?;
        let selected = match id {
            ids::RUN_LIST => crate::output::select(&value["runs"], fields, true),
            ids::RUN_READ => crate::output::select(&value, fields, false),
            ids::WORKFLOW_LIST => value["workflows"].take(),
            _ => value["caches"].take(),
        };
        bytes.clear();
        serde_json::to_writer(&mut bytes, &selected)
            .map_err(|error| ProviderError::jq(error, false))?;
    }
    filter.apply(&bytes, false, out)
}
