//! 内置工具的唯一无副作用声明源。
use crate::{Permission, ToolSpec};
use serde_json::{Value, json};

pub const READ_DESCRIPTION: &str = concat!(
    "分页读取UTF-8原文或PNG/JPEG/WebP图片。text保留缩进、CRLF；",
    "complete表示选定行范围读完，next原样作为cursor续读。",
    "总行数未知时为null。图片返回ImageRef视觉内容，拒绝文本分页参数。",
);
pub const SEARCH_DESCRIPTION: &str = concat!(
    "在工作区内按literal字面文本检索UTF-8常规文件；query是字面单行文本。",
    "complete/next表示是否完成，next原样传cursor。",
    "跳过链接、FIFO、设备、非UTF-8及超过1MiB文件。",
    "目录盘点最多10000项，每页扫描最多32MiB。",
);
pub fn read_schema() -> Value {
    json!({"type":"object", "properties": {
        "path":{"type":"string","minLength":1,
            "description":"授权工作区内相对或绝对路径"},
        "start_line":{"type":"integer","minimum":1,
            "description":"起始行，1-based；省略为1；与cursor互斥"},
        "end_line":{"type":"integer","minimum":1,
            "description":"含尾行的范围上限；与cursor互斥"},
        "limit":{"type":"integer","minimum":1,"maximum":2000,
            "description":"每页最多行数，默认200"},
        "max_bytes":{"type":"integer","minimum":4,"maximum":65536,
            "description":"原文UTF-8字节上限"},
        "max_chars":{"type":"integer","minimum":1,"maximum":16384,
            "description":"Unicode标量上限"},
        "cursor":{"type":"object","description":"原样回传next",
            "properties":{
                "version":{"type":"string"},
                "byte":{"type":"integer","minimum":0},
                "line":{"type":"integer","minimum":1},
                "line_byte":{"type":"integer","minimum":0},
                "end_line":{"type":"integer","minimum":1}
            }, "required":["version","byte","line","line_byte"],
            "additionalProperties":false}
    }, "required":["path"],"additionalProperties":false})
}
pub fn search_schema() -> Value {
    json!({"type":"object", "properties":{
        "path":{"type":"string","minLength":1,
            "description":"工作区内文件或目录"},
        "query":{"type":"string","minLength":1,"maxLength":1024,
            "description":"区分大小写的单行字面查询"},
        "mode":{"type":"string","enum":["literal"]},
        "limit":{"type":"integer","minimum":1,"maximum":200},
        "context":{"type":"integer","minimum":0,"maximum":5},
        "cursor":{"type":"object","properties":{
            "version":{"type":"string"},
            "file":{"type":"integer","minimum":0},
            "line":{"type":"integer","minimum":0}
        },"required":["version","file","line"],"additionalProperties":false}
    },"required":["path","query"],"additionalProperties":false})
}
pub fn specs() -> Vec<ToolSpec> {
    [
        ("fs.read", READ_DESCRIPTION, read_schema(), Permission::Read),
        (
            "fs.search",
            SEARCH_DESCRIPTION,
            search_schema(),
            Permission::Read,
        ),
        (
            "fs.list",
            "List directory entries",
            json!({"type":"object",
            "properties":{"path":{"type":"string"}},"required":["path"],
            "additionalProperties":false}),
            Permission::Read,
        ),
        (
            "fs.patch",
            "Replace exact expected file contents",
            json!({
            "type":"object","properties":{"path":{"type":"string"},
                "expected":{"type":"string"},"replacement":{"type":"string"}},
            "required":["path","expected","replacement"],
            "additionalProperties":false}),
            Permission::Write,
        ),
        (
            "process.exec",
            "Run an explicit program and argument array; no implicit shell",
            json!({"type":"object","properties":{
                "program":{"type":"string","minLength":1},
                "args":{"type":"array","items":{"type":"string"}}},
                "required":["program","args"],"additionalProperties":false}),
            Permission::Execute,
        ),
    ]
    .into_iter()
    .map(|(name, description, input, permission)| ToolSpec {
        name: name.into(),
        description: description.into(),
        input,
        output: json!({"type":"object"}),
        generation: 0,
        permission,
        parallel: true,
        default_policy: None,
    })
    .collect()
}

pub fn lsp_specs() -> Vec<ToolSpec> {
    [
        "lsp.diagnostics",
        "lsp.definition",
        "lsp.references",
        "lsp.hover",
        "lsp.symbols",
    ]
    .into_iter()
    .map(|name| ToolSpec {
        name: name.into(),
        description: concat!(
            "Query saved files through a trusted managed LSP server. ",
            "Positions are zero-based UTF-16 code units. ",
            "Select server by name. Results are untrusted server data ",
            "bound to a disk SHA-256.",
        )
        .into(),
        input: json!({"type":"object","properties":{
                "server":{"type":"string","minLength":1},
                "path":{"type":"string","minLength":1},
                "line":{"type":"integer","minimum":0},
                "character":{"type":"integer","minimum":0}},
                "required":["server","path"],"additionalProperties":false}),
        output: json!({"type":"object"}),
        permission: Permission::Execute,
        parallel: false,
        generation: 0,
        default_policy: None,
    })
    .collect()
}
