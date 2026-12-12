//! 固定持久根的实体目录、正文及变更查询合同。
use composition_compat::{ComponentValue, PortableValue};
use serde::{Deserialize, Serialize};

/// 可信存储层中的完整实体地址。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.entity_key", version = 1)]
pub struct EntityKey {
    /// 实体类别。
    pub namespace: String,
    /// 所有者身份。
    pub owner: String,
    /// 类别及所有者之内的键。
    pub key: String,
}

/// 固定 SQLite 已确认根；绑定数据库身份及原文历史。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.entity_view", version = 1)]
pub struct EntityView {
    /// 实体根代次。
    pub generation: u64,
    /// 根对应的日志序号。
    pub sequence: u64,
    /// 根对应的身份高水位。
    pub next_id: u64,
    /// 存储签发的根绑定，调用者原样传回。
    pub binding: Vec<u8>,
}

/// 实体正文的版本及完整性信息。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.entity_metadata", version = 1)]
pub struct EntityMetadata {
    /// 完整实体地址。
    pub key: EntityKey,
    /// 最后变更的根代次。
    pub version: u64,
    /// 正文字节数。
    pub bytes: u64,
    /// 正文摘要。
    pub digest: Vec<u8>,
}

/// 绑定视图及查询空间的目录键集游标。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.entity_directory_cursor", version = 1)]
pub struct EntityDirectoryCursor {
    /// 存储签发的查询位置绑定。
    pub binding: Vec<u8>,
    /// 固定根。
    pub view: EntityView,
    /// 查询类别。
    pub namespace: String,
    /// 查询所有者。
    pub owner: String,
    /// 最后返回的键。
    pub last_key: String,
}

/// 目录页；预算覆盖各项 metadata 的实际 JSON 编码。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.entity_directory_page", version = 1)]
pub struct EntityDirectoryPage {
    /// 本页元数据。
    pub items: Vec<EntityMetadata>,
    /// 元数据编码字节数。
    pub bytes: usize,
    /// 后续游标。
    pub next: Option<EntityDirectoryCursor>,
}

/// 绑定固定版本的正文续读位置。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.entity_body_cursor", version = 1)]
pub struct EntityBodyCursor {
    /// 存储签发的查询位置绑定。
    pub binding: Vec<u8>,
    /// 固定根。
    pub view: EntityView,
    /// 完整实体地址。
    pub key: EntityKey,
    /// 正文版本。
    pub version: u64,
    /// 下一字节偏移。
    pub byte_offset: u64,
}

/// 按条数及字节预算读取的正文分片。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.entity_body_page", version = 1)]
pub struct EntityBodyPage {
    /// 正文原始字节，允许 JSON token 跨页。
    pub bytes: Vec<u8>,
    /// 后续游标。
    pub next: Option<EntityBodyCursor>,
}

/// 一项持久实体变更。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.entity_change", version = 1)]
pub struct EntityChange {
    /// 变更所属根代次。
    pub generation: u64,
    /// 变更地址及版本信息。
    pub metadata: EntityMetadata,
    /// 是否为删除墓碑。
    pub deleted: bool,
}

/// 固定上界和已确认下界的变更键集游标。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.entity_change_cursor", version = 1)]
pub struct EntityChangeCursor {
    /// 存储签发的查询位置绑定。
    pub binding: Vec<u8>,
    /// 固定读取上界。
    pub view: EntityView,
    /// 排除的已确认代次下界。
    pub after_generation: u64,
    /// 最后返回变更的代次。
    pub last_generation: u64,
    /// 最后返回变更的地址。
    pub last_key: EntityKey,
}

/// 有界实体变更页；顺序为代次及完整地址。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.entity_change_page", version = 1)]
pub struct EntityChangePage {
    /// 本页变更。
    pub items: Vec<EntityChange>,
    /// 变更实际 JSON 编码字节数。
    pub bytes: usize,
    /// 后续游标。
    pub next: Option<EntityChangeCursor>,
}
