//! 文档直接取自Schema；只遍历Schema位置，不把examples中的业务对象当作声明。
use crate::{DRAFT, Error, ErrorKind, Result};
use serde_json::{Value, json};

const MAX_DEPTH: usize = 64;
const MAX_NODES: usize = 65_536;

/// 只保存当前遍历的Schema借用，不建立独立的持久文档模型。
#[derive(Clone, Default)]
struct Context<'a> {
    scope: Vec<&'a Value>,
    predicate: bool,
    required: bool,
}

/// 每个位置独立检查；同对象的合取约束共享字段声明，分支不互借。
struct Walker<'a, F> {
    id: &'a str,
    root: &'a Value,
    remaining: usize,
    visit: F,
}

impl<'a, F> Walker<'a, F>
where
    F: FnMut(&Value, &str, bool) -> Result<()>,
{
    fn budget_error(&self, path: &str) -> Error {
        Error::at(ErrorKind::InvalidSchema, self.id, path, "schema-budget")
    }

    fn walk(
        &mut self,
        node: &'a Value,
        path: &str,
        depth: usize,
        mut context: Context<'a>,
    ) -> Result<()> {
        if depth > MAX_DEPTH || self.remaining == 0 {
            return Err(self.budget_error(path));
        }
        self.remaining -= 1;
        (self.visit)(node, path, context.required)?;
        context.scope.push(node);
        context.scope = self.object_scope(&context.scope, path)?;
        self.walk_maps(node, path, depth, &context)?;
        self.walk_arrays(node, path, depth, &context)?;
        self.walk_schemas(node, path, depth, &context)
    }

    /// 仅展开同一对象的本地引用和allOf；不纳入互斥或条件分支。
    fn object_scope(
        &self,
        sources: &[&'a Value],
        path: &str,
    ) -> Result<Vec<&'a Value>> {
        let mut pending: Vec<_> =
            sources.iter().map(|node| (*node, 0)).collect();
        let mut seen = std::collections::HashSet::new();
        let mut scope = Vec::new();
        while let Some((node, depth)) = pending.pop() {
            if !seen.insert(std::ptr::from_ref(node)) {
                continue;
            }
            if depth > MAX_DEPTH || seen.len() > MAX_NODES {
                return Err(self.budget_error(path));
            }
            scope.push(node);
            self.scope_children(node, depth, &mut pending);
        }
        Ok(scope)
    }

    fn scope_children(
        &self,
        node: &'a Value,
        depth: usize,
        pending: &mut Vec<(&'a Value, usize)>,
    ) {
        if let Some(target) = node
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|reference| reference.strip_prefix('#'))
            .and_then(|pointer| self.root.pointer(pointer))
        {
            pending.push((target, depth + 1));
        }
        if let Some(children) = node.get("allOf").and_then(Value::as_array) {
            pending.extend(children.iter().map(|child| (child, depth + 1)));
        }
    }

    fn field_context(
        &self,
        context: &Context<'a>,
        keyword: &str,
        key: &str,
    ) -> Context<'a> {
        let scope: Vec<_> = context
            .scope
            .iter()
            .filter_map(|node| node.get(keyword)?.get(key))
            .collect();
        let documented = scope
            .iter()
            .any(|node| described(self.root, node, &mut vec![]));
        Context {
            scope,
            predicate: context.predicate,
            required: !context.predicate && !documented,
        }
    }

    fn walk_maps(
        &mut self,
        node: &'a Value,
        path: &str,
        depth: usize,
        context: &Context<'a>,
    ) -> Result<()> {
        for keyword in [
            "properties",
            "patternProperties",
            "definitions",
            "dependencies",
        ] {
            let Some(map) = node.get(keyword).and_then(Value::as_object) else {
                continue;
            };
            for (key, child) in map {
                if keyword == "dependencies" && !child.is_object() {
                    continue;
                }
                let next = match keyword {
                    "definitions" => Context::default(),
                    "dependencies" => context.constraint(false),
                    _ => self.field_context(context, keyword, key),
                };
                let path = format!("{path}/{keyword}/{}", escape(key));
                self.walk(child, &path, depth + 1, next)?;
            }
        }
        Ok(())
    }

    fn walk_arrays(
        &mut self,
        node: &'a Value,
        path: &str,
        depth: usize,
        context: &Context<'a>,
    ) -> Result<()> {
        for keyword in ["allOf", "anyOf", "oneOf", "items"] {
            let Some(children) = node.get(keyword).and_then(Value::as_array)
            else {
                continue;
            };
            for (index, child) in children.iter().enumerate() {
                let next = if keyword == "items" {
                    context.nested()
                } else {
                    context.constraint(false)
                };
                let path = format!("{path}/{keyword}/{index}");
                self.walk(child, &path, depth + 1, next)?;
            }
        }
        Ok(())
    }

    fn walk_schemas(
        &mut self,
        node: &'a Value,
        path: &str,
        depth: usize,
        context: &Context<'a>,
    ) -> Result<()> {
        for keyword in [
            "items",
            "additionalItems",
            "additionalProperties",
            "contains",
            "propertyNames",
            "not",
            "if",
            "then",
            "else",
        ] {
            let Some(child) =
                node.get(keyword).filter(|child| child.is_object())
            else {
                continue;
            };
            let next = match keyword {
                "if" | "not" | "propertyNames" => context.constraint(true),
                "then" | "else" => context.constraint(false),
                _ => context.nested(),
            };
            let path = format!("{path}/{keyword}");
            self.walk(child, &path, depth + 1, next)?;
        }
        Ok(())
    }
}

impl<'a> Context<'a> {
    fn constraint(&self, predicate: bool) -> Self {
        Self {
            scope: self.scope.clone(),
            predicate: self.predicate || predicate,
            required: false,
        }
    }

    /// 数组项和附加属性进入新对象，不能继承容器的同名字段。
    fn nested(&self) -> Self {
        Self {
            predicate: self.predicate,
            ..Self::default()
        }
    }
}

/// 回调的required表示此位置没有可复用的说明，须检查直接或引用文档。
fn walk(
    id: &str,
    root: &Value,
    required: bool,
    visit: impl FnMut(&Value, &str, bool) -> Result<()>,
) -> Result<()> {
    Walker {
        id,
        root,
        remaining: MAX_NODES,
        visit,
    }
    .walk(
        root,
        "",
        0,
        Context {
            required,
            ..Context::default()
        },
    )
}
fn escape(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}
fn described(root: &Value, node: &Value, seen: &mut Vec<String>) -> bool {
    if node
        .get("description")
        .and_then(Value::as_str)
        .is_some_and(|description| !description.trim().is_empty())
    {
        return true;
    }
    let Some(reference) = node.get("$ref").and_then(Value::as_str) else {
        return false;
    };
    let Some(pointer) = reference.strip_prefix('#') else {
        return false;
    };
    if seen.len() >= MAX_DEPTH || seen.iter().any(|old| old == pointer) {
        return false;
    }
    seen.push(pointer.into());
    root.pointer(pointer)
        .is_some_and(|target| described(root, target, seen))
}
pub(crate) fn check_structure(id: &str, root: &Value) -> Result<()> {
    walk(id, root, true, |node, path, required| {
        if let Some(draft) = node.get("$schema")
            && draft.as_str() != Some(DRAFT)
        {
            return Err(Error::at(
                ErrorKind::InvalidSchema,
                id,
                path,
                "schema-dialect",
            ));
        }
        if let Some(reference) = node.get("$ref") {
            let local =
                reference.as_str().filter(|value| value.starts_with('#'));
            if local
                .is_none_or(|reference| root.pointer(&reference[1..]).is_none())
            {
                return Err(Error::at(
                    ErrorKind::InvalidSchema,
                    id,
                    path,
                    "local-reference",
                ));
            }
        }
        if !path.is_empty() && node.get("$id").is_some() {
            return Err(Error::at(
                ErrorKind::InvalidSchema,
                id,
                path,
                "nested-resource-id",
            ));
        }
        if required && !described(root, node, &mut vec![]) {
            return Err(Error::at(
                ErrorKind::MissingDescription,
                id,
                path,
                "description",
            ));
        }
        Ok(())
    })
}

const EXAMPLE_ROOT: &str = "https://configuration.invalid/schema";

/// 同根只克隆及抓取引用一次；每字段探针仅保留指针，不复制整根。
fn example_registry(root: &Value) -> Result<jsonschema::Registry<'static>> {
    let mut embedded = root.clone();
    rebase_references(&mut embedded);
    if let Some(object) = embedded.as_object_mut() {
        object.remove("$id");
    }
    jsonschema::Registry::new()
        .add(EXAMPLE_ROOT, embedded)
        .and_then(|builder| builder.prepare())
        .map_err(|_| {
            Error::at(ErrorKind::InvalidSchema, "", "", "example-registry")
        })
}
fn rebase_references(node: &mut Value) {
    // 此变换仅服务于已验证的Schema节点，不改变默认值/示例内部的同名业务键。
    if let Some(reference) = node.get_mut("$ref")
        && let Some(pointer) =
            reference.as_str().and_then(|value| value.strip_prefix('#'))
    {
        *reference = Value::String(format!("{EXAMPLE_ROOT}#{pointer}"));
    }
    for keyword in [
        "properties",
        "patternProperties",
        "definitions",
        "dependencies",
    ] {
        if let Some(map) = node.get_mut(keyword).and_then(Value::as_object_mut)
        {
            for child in map.values_mut().filter(|child| child.is_object()) {
                rebase_references(child);
            }
        }
    }
    for keyword in ["allOf", "anyOf", "oneOf", "items"] {
        if let Some(children) =
            node.get_mut(keyword).and_then(Value::as_array_mut)
        {
            for child in children {
                rebase_references(child);
            }
        }
    }
    for keyword in [
        "items",
        "additionalItems",
        "additionalProperties",
        "contains",
        "propertyNames",
        "not",
        "if",
        "then",
        "else",
    ] {
        if let Some(child) =
            node.get_mut(keyword).filter(|child| child.is_object())
        {
            rebase_references(child);
        }
    }
}
pub(crate) fn check_examples(
    id: &str,
    root: &Value,
    patterns: jsonschema::PatternCache,
) -> Result<()> {
    let registry = example_registry(root).map_err(|mut error| {
        error.definition = id.into();
        error
    })?;
    walk(id, root, false, |node, path, _| {
        let defaults = node.get("default").into_iter();
        let examples = node
            .get("examples")
            .and_then(Value::as_array)
            .into_iter()
            .flatten();
        let values = defaults.chain(examples).collect::<Vec<_>>();
        if values.is_empty() {
            return Ok(());
        }
        let validator = jsonschema::draft7::options()
            .should_validate_formats(true)
            .with_registry(&registry)
            .with_pattern_cache(patterns.clone())
            .build(&json!({"$ref": format!("{EXAMPLE_ROOT}#{path}")}))
            .map_err(|_| {
                Error::at(ErrorKind::InvalidSchema, id, path, "example-schema")
            })?;
        if values.iter().any(|value| !validator.is_valid(value)) {
            return Err(Error::at(
                ErrorKind::InvalidExample,
                id,
                path,
                "default-or-example",
            ));
        }
        Ok(())
    })
}
