//! 标准容器透明复用元素契约，不赋予共享指针跨语言身份
use crate::{ComponentValue, Error, Result, Shape, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    hash::BuildHasher,
    rc::Rc,
    sync::Arc,
};

impl<T: ComponentValue + Clone> ComponentValue for Rc<T> {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        T::shape(types)
    }
    fn into_value(self) -> Result<Value> {
        Rc::unwrap_or_clone(self).into_value()
    }
    fn from_value(value: Value) -> Result<Self> {
        Ok(Rc::new(T::from_value(value)?))
    }
}

// 拥有型文本沿用 String 的协议形状，容量元数据留在 Rust 表示内部。
impl ComponentValue for Box<str> {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        String::shape(types)
    }

    fn into_value(self) -> Result<Value> {
        self.into_string().into_value()
    }

    fn from_value(value: Value) -> Result<Self> {
        Ok(String::from_value(value)?.into_boxed_str())
    }
}

impl<T: ComponentValue + Clone> ComponentValue for Arc<T> {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        T::shape(types)
    }
    fn into_value(self) -> Result<Value> {
        Arc::unwrap_or_clone(self).into_value()
    }
    fn from_value(value: Value) -> Result<Self> {
        Ok(Arc::new(T::from_value(value)?))
    }
}

impl<T: ComponentValue, const N: usize> ComponentValue for [T; N] {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        let element = T::shape(types);
        Shape::Tuple(vec![element; N])
    }
    fn into_value(self) -> Result<Value> {
        Vec::from(self).into_value()
    }
    fn from_value(value: Value) -> Result<Self> {
        Vec::<T>::from_value(value)?
            .try_into()
            .map_err(|_| Error::ValueType("array length"))
    }
}

impl<T: ComponentValue + Ord> ComponentValue for BTreeSet<T> {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        Vec::<T>::shape(types)
    }
    fn into_value(self) -> Result<Value> {
        self.into_iter().collect::<Vec<_>>().into_value()
    }
    fn from_value(value: Value) -> Result<Self> {
        let mut set = Self::new();
        for value in Vec::<T>::from_value(value)? {
            if !set.insert(value) {
                return Err(Error::ValueType("set with unique elements"));
            }
        }
        Ok(set)
    }
}

impl<T: ComponentValue, S: BuildHasher + Default> ComponentValue
    for HashMap<String, T, S>
{
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        BTreeMap::<String, T>::shape(types)
    }
    fn into_value(self) -> Result<Value> {
        self.into_iter().collect::<BTreeMap<_, _>>().into_value()
    }
    fn from_value(value: Value) -> Result<Self> {
        Ok(BTreeMap::<String, T>::from_value(value)?
            .into_iter()
            .collect())
    }
}

impl ComponentValue for usize {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        u64::shape(types)
    }
    fn into_value(self) -> Result<Value> {
        u64::try_from(self)
            .map_err(|_| Error::ValueType("u64 usize"))?
            .into_value()
    }
    fn from_value(value: Value) -> Result<Self> {
        Self::try_from(u64::from_value(value)?)
            .map_err(|_| Error::ValueType("usize range"))
    }
}

impl ComponentValue for isize {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        i64::shape(types)
    }
    fn into_value(self) -> Result<Value> {
        i64::try_from(self)
            .map_err(|_| Error::ValueType("i64 isize"))?
            .into_value()
    }
    fn from_value(value: Value) -> Result<Self> {
        Self::try_from(i64::from_value(value)?)
            .map_err(|_| Error::ValueType("isize range"))
    }
}
