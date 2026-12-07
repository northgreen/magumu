//! 有界纯展开器；已批准图是唯一工具选择来源。
use super::*;
const MAX_DEPTH: usize = 16;
const MAX_GROUPS: usize = 256;
const MAX_MEMBERS: usize = 256;
const MAX_VISITS: usize = 8192;

pub(super) fn validate_definition(definition: &Definition) -> Result<()> {
    let valid = |name: &str| {
        !name.is_empty()
            && name.len() <= 128
            && name.trim() == name
            && !name.chars().any(char::is_control)
    };
    if !valid(&definition.name)
        || definition.members.len() > MAX_MEMBERS
        || definition.description.len() > 4096
        || definition.members.iter().any(|member| match member {
            Member::Tool(name) | Member::Capability(name) => !valid(name),
        })
    {
        return Err(Error::Configuration("非法能力定义或成员数量超限".into()));
    }
    Ok(())
}
pub(super) fn resolve(
    entries: &BTreeMap<String, Entry>,
    tools: &[String],
    groups: &[String],
) -> Result<Selection> {
    expand(entries, tools, groups, true)
}
pub(super) fn resolve_role(
    entries: &BTreeMap<String, Entry>,
    role: &Role,
    strict: bool,
) -> Result<Selection> {
    let mut selection =
        expand(entries, &role.tools, &role.capabilities, strict)?;
    if role.disabled_tools.is_empty() && role.disabled_capabilities.is_empty() {
        return Ok(selection);
    }
    // 禁组按声明内容过滤；撤权后仍须阻止直接选中的同名工具。
    let mut exclusions = entries.clone();
    for entry in exclusions.values_mut() {
        entry.approved = true;
        entry.live = true;
        entry.pending = false;
    }
    let excluded = expand(
        &exclusions,
        &role.disabled_tools,
        &role.disabled_capabilities,
        true,
    )?;
    selection
        .tools
        .retain(|tool| !excluded.contains(&tool.name));
    Ok(selection)
}
fn expand(
    entries: &BTreeMap<String, Entry>,
    tools: &[String],
    groups: &[String],
    strict: bool,
) -> Result<Selection> {
    if entries.len() > MAX_GROUPS {
        return Err(Error::Configuration("能力目录超过256项".into()));
    }
    let mut walk = Walk {
        strict,
        entries,
        selection: Selection::default(),
        visits: 0,
    };
    for tool in tools {
        walk.add(tool, &[])?;
    }
    for group in groups {
        walk.group(group, &mut vec![])?;
    }
    Ok(walk.selection)
}
struct Walk<'a> {
    strict: bool,
    entries: &'a BTreeMap<String, Entry>,
    selection: Selection,
    visits: usize,
}
impl Walk<'_> {
    fn visit(&mut self) -> Result<()> {
        self.visits += 1;
        if self.visits > MAX_VISITS {
            return Err(Error::Configuration("能力展开超过8192个节点".into()));
        }
        Ok(())
    }
    fn add(&mut self, name: &str, path: &[Source]) -> Result<()> {
        self.visit()?;
        if let Some(tool) = self
            .selection
            .tools
            .iter_mut()
            .find(|tool| tool.name == name)
        {
            if !tool.sources.iter().any(|source| source == path) {
                tool.sources.push(path.to_vec());
            }
        } else {
            self.selection.tools.push(ResolvedTool {
                name: name.into(),
                sources: vec![path.to_vec()],
            });
        }
        Ok(())
    }
    fn group(&mut self, name: &str, path: &mut Vec<Source>) -> Result<()> {
        self.visit()?;
        if path.len() >= MAX_DEPTH
            || path.iter().any(|source| source.name == name)
        {
            return Err(Error::Configuration(format!(
                "能力循环或深度超过16：{name}"
            )));
        }
        let entry = self
            .entries
            .get(name)
            .ok_or_else(|| Error::Unknown(format!("未知能力：{name}")))?;
        if entry.pending {
            return Ok(());
        }
        if !entry.approved || !entry.live {
            return if self.strict {
                Err(Error::Unknown(format!("未发布能力：{name}")))
            } else {
                Ok(())
            };
        }
        path.push(Source {
            instance: entry.instance,
            name: name.into(),
            revision: entry.revision,
        });
        for member in &entry.definition.members {
            match member {
                Member::Tool(name) => self.add(name, path)?,
                Member::Capability(name) => self.group(name, path)?,
            }
        }
        path.pop();
        Ok(())
    }
}
