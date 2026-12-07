//! 紧凑的有序值字段；小记录只分配实际字段，不预留树节点的空槽。
use super::Value;
use std::{
    collections::BTreeMap,
    ops::{Index, IndexMut},
};

/// 按字段名排序的值映射。迭代顺序及重复键的最后写入语义与BTreeMap相同。
/// 数组、迭代器和BTreeMap均可直接转换；查找使用二分，插入/删除移动后缀。
/// 适用于跨语言小记录，不缓存契约、对象能力或校验结果。
#[derive(Clone, Debug, Default)]
pub struct ValueMap(Vec<(String, Value)>);

impl ValueMap {
    /// 创建不分配字段空间的空映射
    pub const fn new() -> Self {
        Self(Vec::new())
    }
    /// 实际字段数
    pub fn len(&self) -> usize {
        self.0.len()
    }
    /// 是否没有字段
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    fn position(&self, key: &str) -> Result<usize, usize> {
        self.0.binary_search_by(|(name, _)| name.as_str().cmp(key))
    }
    /// 二分借用字段，不存在返回None
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.position(key).ok().map(|i| &self.0[i].1)
    }
    /// 可变借用已有值，不改变键顺序
    pub fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
        self.position(key).ok().map(|i| &mut self.0[i].1)
    }
    /// 检查键是否已存在
    pub fn contains_key(&self, key: &str) -> bool {
        self.position(key).is_ok()
    }
    /// 排序插入或替换，返回被替换的值；保留最后写入语义
    pub fn insert(&mut self, key: String, value: Value) -> Option<Value> {
        match self.position(&key) {
            Ok(i) => Some(std::mem::replace(&mut self.0[i].1, value)),
            Err(i) => {
                self.0.insert(i, (key, value));
                None
            }
        }
    }
    /// 移除并交还拥有型值，不存在返回None
    pub fn remove(&mut self, key: &str) -> Option<Value> {
        self.position(key).ok().map(|i| self.0.remove(i).1)
    }
    /// 按字段名字典序借用键和值
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&String, &Value)> {
        self.0.iter().map(|(key, value)| (key, value))
    }
    /// 按字典序借用键
    pub fn keys(&self) -> impl ExactSizeIterator<Item = &String> {
        self.0.iter().map(|(key, _)| key)
    }
    /// 按对应键的字典序借用值
    pub fn values(&self) -> impl ExactSizeIterator<Item = &Value> {
        self.0.iter().map(|(_, value)| value)
    }
}
impl<const N: usize> From<[(String, Value); N]> for ValueMap {
    fn from(fields: [(String, Value); N]) -> Self {
        fields.into_iter().collect()
    }
}
impl From<BTreeMap<String, Value>> for ValueMap {
    fn from(fields: BTreeMap<String, Value>) -> Self {
        Self(fields.into_iter().collect())
    }
}
impl From<ValueMap> for BTreeMap<String, Value> {
    fn from(fields: ValueMap) -> Self {
        fields.into_iter().collect()
    }
}
impl FromIterator<(String, Value)> for ValueMap {
    fn from_iter<T: IntoIterator<Item = (String, Value)>>(iter: T) -> Self {
        let mut fields: Vec<_> = iter.into_iter().collect();
        // 稳定排序后只留下同名的最后一项，与标准映射collect保持一致。
        fields.sort_by(|a, b| a.0.cmp(&b.0));
        fields.dedup_by(|later, earlier| {
            if later.0 != earlier.0 {
                return false;
            }
            std::mem::swap(&mut later.1, &mut earlier.1);
            true
        });
        Self(fields)
    }
}
impl IntoIterator for ValueMap {
    type Item = (String, Value);
    type IntoIter = std::vec::IntoIter<Self::Item>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}
impl<'a> IntoIterator for &'a ValueMap {
    type Item = (&'a String, &'a Value);
    type IntoIter = std::iter::Map<
        std::slice::Iter<'a, (String, Value)>,
        fn(&'a (String, Value)) -> (&'a String, &'a Value),
    >;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter().map(|(key, value)| (key, value))
    }
}
impl Index<&str> for ValueMap {
    type Output = Value;
    fn index(&self, key: &str) -> &Value {
        self.get(key).expect("missing value key")
    }
}
impl IndexMut<&str> for ValueMap {
    fn index_mut(&mut self, key: &str) -> &mut Value {
        self.get_mut(key).expect("missing value key")
    }
}
