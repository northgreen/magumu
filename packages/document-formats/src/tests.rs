//! 各格式真实解析的生成数据与错误边界。
use super::*;
use composition_compat::ExportObject;
use proptest::prelude::*;

fn field_line(format: &str, key: &str, value: &str) -> String {
    match format {
        "textile" => format!("p({key}). {value}\n"),
        "rdoc" => format!("{key}:: {value}\n"),
        "creole" => format!("<<{key} {value}>>\n"),
        "wiki" | "mediawiki" => format!("<!-- {key}: {value} -->\n"),
        "pod" => format!("=for {key} {value}\n\n"),
        _ => format!(":{key}: {value}\n"),
    }
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn all_formats_interpret_metadata_and_preserve_body(
        name in "[a-z][a-z0-9]{1,20}",
        description in "[a-zA-Z]{1,40}",
        body in "[\\p{L}\\p{N} \\n]{1,256}",
        disabled in any::<bool>(),
    ) {
        prop_assert_eq!(
            Formats::contract(),
            magumu_document_reader::DocumentReader::contract()
        );
        for format in EXTENSIONS {
            let header = [
                field_line(format, "name", &name),
                field_line(format, "description", &description),
                field_line(
                    format, "disable-model-invocation", &disabled.to_string()
                ),
            ].concat();
            let boundary = if *format == "pod" { "=cut\n" } else { "" };
            let body = format!("\n{body}");
            let text = format!("{header}{boundary}{body}");
            let input = Input {
                format: (*format).into(),
                text: text.clone(),
                kind: Kind::Skill,
                metadata_only: false,
            };
            let output = parse(input.clone()).unwrap();
            prop_assert_eq!(&output.body, &body);
            let metadata = output.metadata.unwrap();
            prop_assert_eq!(&metadata.name, &name);
            prop_assert_eq!(&metadata.description, &description);
            prop_assert_eq!(metadata.disable_model_invocation, disabled);
            let metadata_only = parse(Input {
                metadata_only: true,
                ..input.clone()
            }).unwrap();
            prop_assert!(metadata_only.body.is_empty());

            let duplicate = format!(
                "{header}{}{boundary}{body}",
                field_line(format, "name", &name)
            );
            prop_assert_eq!(
                parse(Input { text: duplicate, ..input.clone() }).unwrap_err(),
                Failure::InvalidMetadata
            );
            let invalid_bool = format!(
                "{}{}{boundary}{body}",
                [
                    field_line(format, "name", &name),
                    field_line(format, "description", &description),
                ].concat(),
                field_line(format, "disable-model-invocation", &name)
            );
            prop_assert_eq!(
                parse(Input { text: invalid_bool, ..input.clone() }).unwrap_err(),
                Failure::InvalidMetadata
            );
            prop_assert_eq!(
                parse(Input { kind: Kind::Instruction, ..input.clone() })
                    .unwrap().body,
                text
            );
            prop_assert_eq!(
                parse(Input {
                    format: format!("unsupported-{name}"),
                    ..input
                }).unwrap_err(),
                Failure::UnsupportedFormat
            );
            prop_assert_eq!(
                parse(Input {
                    format: (*format).into(),
                    text: "a".repeat(2 * 1024 * 1024 + 1),
                    kind: Kind::Instruction,
                    metadata_only: false,
                }).unwrap_err(),
                Failure::TooLarge
            );
        }
    }
}
