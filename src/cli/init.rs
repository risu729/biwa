use crate::Result;
use crate::{config::format::ConfigFormat, config::types::Config};
use color_eyre::eyre::{bail, eyre};
use serde_json::json;
use std::fs;
use std::path::Path;

/// Initialize a biwa configuration file.
#[derive(usage_rs::Args, Debug)]
#[usage(effect = "write")]
pub(super) struct Init {
    /// Force overwrite if file exists.
    #[usage(long, short, effect = "destructive")]
    force: bool,

    /// Format to generate (toml, json, jsonc, json5, yaml, yml).
    #[usage(long, default = "toml")]
    format: String,
}

impl Init {
    /// Run the initialization logic.
    pub(super) fn run(self) -> Result<()> {
        let (filename, content) = self.generate()?;
        let path = Path::new(&filename);
        if path.exists() && !self.force {
            bail!("{} already exists. Use --force to overwrite.", filename);
        }

        fs::write(path, content)?;
        eprintln!("Created {filename}");
        Ok(())
    }

    /// Generates the configuration content based on the selected format.
    fn generate(&self) -> Result<(String, String)> {
        let filename = format!("biwa.{}", self.format.to_ascii_lowercase());
        let schema_url = "https://biwa.takuk.me/schema/config.json";

        let format = ConfigFormat::from_extension(&self.format)
            .ok_or_else(|| eyre!("Unsupported format: {}", self.format))?;

        let content = match format {
            ConfigFormat::Toml => {
                let template = Config::template(format);
                format!("#:schema {schema_url}\n\n{template}")
            }
            ConfigFormat::Yaml => {
                let template = Config::template(format);
                format!("# yaml-language-server: $schema={schema_url}\n{template}")
            }
            ConfigFormat::Json => {
                let config = Config::default();
                let mut value = serde_json::to_value(&config)?;
                if let Some(obj) = value.as_object_mut() {
                    obj.insert("$schema".to_owned(), json!(schema_url));
                }
                serde_json::to_string_pretty(&value)?
            }
            ConfigFormat::Json5 => {
                // Start from the JSON5 template (with comments)
                let template = Config::template(format);
                let body = template_body_without_opening_brace(&template);

                if self.format.eq_ignore_ascii_case("jsonc") {
                    // For JSONC, keep comments but ensure keys are quoted and $schema uses JSON syntax.
                    let body = quote_keys_for_jsonc(&body);
                    format!("{{\n  \"$schema\": \"{schema_url}\",\n{body}")
                } else {
                    // For JSON5, keep the original JSON5-style keys and schema.
                    format!("{{\n  $schema: \"{schema_url}\",\n{body}")
                }
            }
        };

        Ok((filename, content))
    }
}

/// Returns a config template body without the opening object brace.
fn template_body_without_opening_brace(template: &str) -> String {
    let mut lines = template.lines();
    for line in lines.by_ref() {
        if line.trim() == "{" {
            break;
        }
    }
    lines.collect::<Vec<_>>().join("\n")
}

/// Helper to quote keys for JSONC format, preserving comments.
fn quote_keys_for_jsonc(body: &str) -> String {
    body.lines()
        .map(|line| {
            let indent_len = line
                .char_indices()
                .find(|(_, c)| !c.is_whitespace())
                .map_or(line.len(), |(i, _)| i);
            let (indent, trimmed) = line.split_at(indent_len);
            if trimmed.is_empty() {
                return indent.to_owned();
            }

            let (prefix, content) =
                trimmed
                    .strip_prefix("//")
                    .map_or((String::new(), trimmed), |comment_body| {
                        let comment_trimmed = comment_body.trim_start();
                        let prefix_len = comment_body.len().saturating_sub(comment_trimmed.len());
                        #[expect(
                            clippy::string_slice,
                            reason = "Index derived from length difference"
                        )]
                        let comment_prefix = &comment_body[..prefix_len];
                        (format!("//{comment_prefix}"), comment_trimmed)
                    });

            if let Some(colon_idx) = content.find(':') {
                let (key, rest) = content.split_at(colon_idx);

                let is_simple_key = !key.is_empty()
                    && !key.starts_with('"')
                    && key
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');

                if is_simple_key {
                    return format!("{indent}{prefix}\"{key}\"{rest}");
                }
            }

            line.to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use insta::assert_snapshot;
    use pretty_assertions::assert_eq;
    use rstest::rstest;

    #[rstest]
    #[case("toml")]
    #[case("json")]
    #[case("jsonc")]
    #[case("json5")]
    #[case("yaml")]
    #[case("yml")]
    fn init_generate(#[case] format: &str) -> Result<()> {
        let init = Init {
            force: false,
            format: format.to_owned(),
        };
        let (filename, content) = init.generate()?;
        assert_eq!(filename, format!("biwa.{format}"));
        assert_snapshot!(format!("init_{}", format), content);
        Ok(())
    }
}
