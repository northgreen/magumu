//! 输出项和函数参数按index/id绑定；done与completed交叉验证
use super::*;
pub(super) struct Arguments {
    id: String,
    text: String,
    done: bool,
}
impl Parser {
    pub(super) fn item(&mut self, event: &Value, done: bool) -> Result<()> {
        let index = index(event, "output_index")?;
        let item = &event["item"];
        required(item, "id")?;
        self.account(serde_json::to_vec(item)?.len())?;
        if self.done.contains(&index)
            || (!done && self.items.contains_key(&index))
        {
            return Err(Error::Protocol("Responses输出项重复".into()));
        }
        if let Some(previous) = self.items.get(&index)
            && (previous["id"] != item["id"]
                || previous["type"] != item["type"])
        {
            return Err(Error::Protocol("Responses输出项身份发生改变".into()));
        }
        self.items.insert(index, item.clone());
        if done {
            self.done.insert(index);
        }
        Ok(())
    }
    pub(super) fn argument(&mut self, event: &Value, done: bool) -> Result<()> {
        let index = index(event, "output_index")?;
        let id = required(event, "item_id")?;
        let key = if done { "arguments" } else { "delta" };
        let text = event[key].as_str().ok_or_else(|| {
            Error::Protocol("Responses参数必须为字符串".into())
        })?;
        self.account(text.len())?;
        let state = self.arguments.entry(index).or_insert_with(|| Arguments {
            id: id.into(),
            text: String::new(),
            done: false,
        });
        if state.id != id || state.done {
            return Err(Error::Protocol(
                "Responses参数身份改变或done后仍有增量".into(),
            ));
        }
        if done {
            if !text.starts_with(&state.text) {
                return Err(Error::Protocol(
                    "Responses参数done与增量冲突".into(),
                ));
            }
            state.text = text.into();
        } else {
            state.text.push_str(text);
        }
        state.done = done;
        Ok(())
    }
    fn validate_text(&self, output: &[Value]) -> Result<()> {
        for ((index, part), streamed) in &self.text {
            let canonical = output
                .get(*index as usize)
                .and_then(|item| item["content"].get(*part as usize))
                .and_then(|part| {
                    part["text"].as_str().or_else(|| part["refusal"].as_str())
                })
                .ok_or_else(|| {
                    Error::Protocol("Responses终态遗漏正文".into())
                })?;
            if !canonical.starts_with(streamed) {
                return Err(Error::Protocol(
                    "Responses终态正文与增量冲突".into(),
                ));
            }
        }
        Ok(())
    }
    fn account(&mut self, bytes: usize) -> Result<()> {
        self.total = self.total.saturating_add(bytes);
        if self.total > 2_097_152 {
            return Err(Error::Protocol("Responses输出累计超过2MiB".into()));
        }
        Ok(())
    }
    pub(super) fn validate_items(&self, output: &[Value]) -> Result<()> {
        self.validate_text(output)?;
        for (index, item) in &self.items {
            let final_item = output.get(*index as usize).ok_or_else(|| {
                Error::Protocol("Responses终态遗漏输出项".into())
            })?;
            if item["id"] != final_item["id"]
                || item["type"] != final_item["type"]
                || (self.done.contains(index)
                    && !completed_item_matches(item, final_item))
            {
                return Err(Error::Protocol(
                    "Responses终态与输出项冲突".into(),
                ));
            }
        }
        for (index, args) in &self.arguments {
            let item = output.get(*index as usize).ok_or_else(|| {
                Error::Protocol("Responses终态遗漏函数参数".into())
            })?;
            let text = required(item, "arguments")?;
            if item["type"] != "function_call"
                || item["id"] != args.id
                || !text.starts_with(&args.text)
                || (args.done && text != args.text)
            {
                return Err(Error::Protocol(
                    "Responses终态与函数参数冲突".into(),
                ));
            }
        }
        Ok(())
    }
}

/// Azure可在终态首次补全reasoning密文；已有密文及其他已完成字段保持原值。
fn completed_item_matches(before: &Value, after: &Value) -> bool {
    if before == after {
        return true;
    }
    if before["type"] != "reasoning" || !before["encrypted_content"].is_null() {
        return false;
    }
    if after["encrypted_content"]
        .as_str()
        .is_none_or(|content| content.is_empty())
    {
        return false;
    }
    let (Some(before), Some(after)) = (before.as_object(), after.as_object())
    else {
        return false;
    };
    let fields = |object: &serde_json::Map<String, Value>| {
        object.len() - usize::from(object.contains_key("encrypted_content"))
    };
    fields(before) == fields(after)
        && before.iter().all(|(key, value)| {
            key == "encrypted_content" || after.get(key) == Some(value)
        })
}
