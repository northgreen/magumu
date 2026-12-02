//! 可选文本格式的身份与元数据解释器；正文保留原始连续字节。
//! 组件只处理授权文本，完全没有文件、网络或宿主控制依赖。
#![deny(missing_docs)]
use composition_compat::component_interface;
use magumu_document_reader::{
    Description, Failure, Input, Kind, Metadata, Output,
};
use std::collections::BTreeMap;

const VERSION: &str = "magumu.document-formats/1";
#[cfg(test)]
mod tests;
const EXTENSIONS: &[&str] = &[
    "textile",
    "rdoc",
    "creole",
    "wiki",
    "mediawiki",
    "rst",
    "asciidoc",
    "adoc",
    "asc",
    "pod",
];
/// 同源可部署的文档 Reader，生命周期由原 core 组件图负责。
#[derive(Default, composition_compat::Component)]
#[component(portable, input_name = "documents.formats.inputs")]
pub struct Formats {}
#[component_interface(
    namespace = "documents",
    name = "reader",
    version = 1,
    portable
)]
impl Formats {
    /// 格式发现由实现拥有，宿主据此查找对应文件。
    pub fn describe(&self) -> composition_compat::Result<Description> {
        Ok(Description {
            implementation: VERSION.into(),
            extensions: EXTENSIONS.iter().map(|s| (*s).into()).collect(),
        })
    }
    /// 真实解析各格式文档头，业务失败保留固定错误类型。
    pub fn read(
        &self,
        input: Input,
    ) -> composition_compat::Result<Result<Output, Failure>> {
        Ok(parse(input))
    }
}

fn parse(input: Input) -> Result<Output, Failure> {
    if !EXTENSIONS.contains(&input.format.as_str()) {
        return Err(Failure::UnsupportedFormat);
    }
    if input.text.len() > 2 * 1024 * 1024 {
        return Err(Failure::TooLarge);
    }
    if input.kind == Kind::Instruction {
        return Ok(Output {
            metadata: None,
            body: if input.metadata_only {
                String::new()
            } else {
                input.text
            },
            implementation: VERSION.into(),
        });
    }
    let (fields, body) = header(&input.text, &input.format)?;
    let metadata = metadata(fields)?;
    Ok(Output {
        metadata: Some(metadata),
        body: if input.metadata_only {
            String::new()
        } else {
            body.into()
        },
        implementation: VERSION.into(),
    })
}

fn metadata(mut fields: BTreeMap<String, String>) -> Result<Metadata, Failure> {
    let mut take =
        |key: &str| fields.remove(key).ok_or(Failure::InvalidMetadata);
    let name = take("name")?;
    let description = take("description")?;
    if name.is_empty() || description.trim().is_empty() {
        return Err(Failure::InvalidMetadata);
    }
    let disabled = match fields.remove("disable-model-invocation").as_deref() {
        None | Some("false") => false,
        Some("true") => true,
        _ => return Err(Failure::InvalidMetadata),
    };
    let parameters = fields
        .remove("parameters")
        .map(|text| {
            serde_yaml::from_str(&text).map_err(|_| Failure::InvalidMetadata)
        })
        .transpose()?
        .unwrap_or_default();
    let metadata = Metadata {
        name,
        description,
        path: fields.remove("path"),
        disable_model_invocation: disabled,
        parameters,
    };
    if !fields.is_empty() {
        return Err(Failure::InvalidMetadata);
    }
    Ok(metadata)
}

fn header<'a>(
    text: &'a str,
    format: &str,
) -> Result<(BTreeMap<String, String>, &'a str), Failure> {
    let mut fields = BTreeMap::new();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if format == "pod" && (trimmed.is_empty() || trimmed == "=pod") {
            offset += line.len();
            continue;
        }
        if format == "pod" && trimmed == "=cut" {
            offset += line.len();
            return Ok((fields, &text[offset..]));
        }
        let Some((key, value)) = field(trimmed, format) else {
            if fields.is_empty() {
                return Err(Failure::InvalidMetadata);
            }
            return Ok((fields, &text[offset..]));
        };
        if offset + line.len() > 16 * 1024 {
            return Err(Failure::TooLarge);
        }
        let key = key.to_ascii_lowercase().replace('_', "-");
        if fields.insert(key, value.trim().into()).is_some() {
            return Err(Failure::InvalidMetadata);
        }
        offset += line.len();
    }
    Ok((fields, &text[offset..]))
}

/// 元数据用各格式的原生属性、字段、段落类别、宏或注释表达。
fn field<'a>(line: &'a str, format: &str) -> Option<(&'a str, &'a str)> {
    match format {
        "rst" | "asciidoc" | "adoc" | "asc" => {
            line.strip_prefix(':')?.split_once(':')
        }
        "rdoc" => line.split_once("::"),
        "textile" => line.strip_prefix("p(")?.split_once(")."),
        "creole" => line
            .strip_prefix("<<")?
            .strip_suffix(">>")?
            .split_once(char::is_whitespace),
        "wiki" | "mediawiki" => line
            .strip_prefix("<!--")?
            .strip_suffix("-->")?
            .trim()
            .split_once(':'),
        "pod" => line.strip_prefix("=for ")?.split_once(char::is_whitespace),
        _ => None,
    }
}
