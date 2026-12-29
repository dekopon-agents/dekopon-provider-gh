use std::io::Write;

use jaq_core::{
    Compiler, Ctx, Vars,
    data::JustLut,
    load::{self, Arena, File, Loader},
};
use jaq_json::Val;
use serde_json::Value;

use crate::{ProviderError, ids};

pub(crate) struct Filter(jaq_core::Filter<JustLut<Val>>);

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
            .chain(jaq_json::funs());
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
                Val::Null => writeln!(out),
                Val::TStr(text) => writeln!(out, "{}", jaq_json::bstr(&*text)),
                value => writeln!(out, "{value}"),
            }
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
        let value: Value = crate::decode(&bytes)?;
        let fields = fields.as_deref().ok_or_else(crate::invalid_input)?;
        let selected = match id {
            ids::RUN_LIST => crate::output::select(&value["runs"], fields, true),
            ids::RUN_READ => crate::output::select(&value, fields, false),
            ids::WORKFLOW_LIST => value["workflows"].clone(),
            _ => value["caches"].clone(),
        };
        bytes.clear();
        serde_json::to_writer(&mut bytes, &selected)
            .map_err(|error| ProviderError::jq(error, false))?;
    }
    filter.apply(&bytes, false, out)
}
