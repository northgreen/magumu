//! Lua 子组件依赖声明的严格数据解析。
use composition_compat::{Presence, Requirement};
use mlua::{Table, Value};

pub(crate) fn parse(table: Table) -> mlua::Result<Vec<Requirement<String>>> {
    let length = table.raw_len();
    let mut count = 0;
    for pair in table.clone().pairs::<Value, Value>() {
        let (key, _) = pair?;
        count += 1;
        if !matches!(key, Value::Integer(index) if index > 0 && index as usize <= length)
        {
            return Err(mlua::Error::external("inject需要连续列表"));
        }
    }
    if count != length {
        return Err(mlua::Error::external("inject需要连续列表"));
    }
    table
        .sequence_values::<Table>()
        .map(parse_requirement)
        .collect()
}

fn parse_requirement(
    value: mlua::Result<Table>,
) -> mlua::Result<Requirement<String>> {
    let table = value?;
    for pair in table.clone().pairs::<String, Value>() {
        let (key, _) = pair?;
        if key != "target" && key != "presence" {
            return Err(mlua::Error::external(format!("未知依赖字段: {key}")));
        }
    }
    let target = string_field(&table, "target")?;
    let presence = match string_field(&table, "presence")?.as_str() {
        "Required" => Presence::Required,
        "Optional" => Presence::Optional,
        _ => {
            return Err(mlua::Error::external(
                "presence需要Required或Optional",
            ));
        }
    };
    Ok(Requirement { target, presence })
}

fn string_field(table: &Table, name: &str) -> mlua::Result<String> {
    let Value::String(value) = table.raw_get::<Value>(name)? else {
        return Err(mlua::Error::external(format!("{name}需要字符串")));
    };
    Ok(value.to_str()?.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependency_records_reject_legacy_and_malformed_data() {
        let lua = mlua::Lua::new();
        for source in [
            "{'example/v1'}",
            "{{target='example/v1'}}",
            "{{target=1,presence='Required'}}",
            "{{target='example/v1',presence='optional'}}",
            "{{target='example/v1',presence='Optional',extra=true}}",
            "{[2]={target='example/v1',presence='Required'}}",
        ] {
            let table = lua.load(source).eval::<Table>().unwrap();
            assert!(parse(table).is_err(), "{source}");
        }
        let table = lua
            .load("{{target='example/v1',presence='Optional'}}")
            .eval::<Table>()
            .unwrap();
        assert_eq!(
            parse(table).unwrap(),
            vec![Requirement::optional("example/v1".into())]
        );
    }
}
