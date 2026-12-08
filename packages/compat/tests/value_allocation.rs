//! 转换只遍历数据，不重建类型图；已知长度的列表不分配多余Value槽位。
use composition_compat::{ComponentValue, Error, Result, Shape, Value};
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicUsize, Ordering},
};

static SHAPES: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, PartialEq)]
struct Counted(u64);

impl ComponentValue for Counted {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        SHAPES.fetch_add(1, Ordering::SeqCst);
        u64::shape(types)
    }

    fn into_value(self) -> Result<Value> {
        self.0.into_value()
    }

    fn from_value(value: Value) -> Result<Self> {
        Ok(Self(u64::from_value(value)?))
    }
}

#[derive(ComponentValue, Debug, PartialEq)]
#[component_value(name = "test.allocation.node", version = 1)]
struct Node {
    id: Counted,
    children: Vec<Node>,
    content: Content,
}

#[derive(ComponentValue, Debug, PartialEq)]
#[component_value(name = "test.allocation.content", version = 1)]
enum Content {
    Text { text: String },
    Empty,
}

fn node(id: u64) -> Node {
    Node {
        id: Counted(id),
        children: vec![],
        content: Content::Text {
            text: format!("node {id}"),
        },
    }
}

#[test]
fn batch_conversion_never_builds_a_type_graph_per_node() {
    // 显式描述仍递归登记完整名义类型，转换路径不调用shape。
    let mut types = BTreeMap::new();
    Node::shape(&mut types);
    assert_eq!(types.len(), 2);
    let before = SHAPES.load(Ordering::SeqCst);
    let mut source = node(0);
    source.children = (1..=128).map(node).collect();

    let value = source.into_value().unwrap();
    let restored = Node::from_value(value).unwrap();

    assert_eq!(SHAPES.load(Ordering::SeqCst), before);
    assert_eq!(restored.children.len(), 128);
    assert_eq!(restored.children[127], node(128));
}

#[test]
fn known_length_lists_allocate_exact_value_capacity() {
    for len in [0usize, 1, 2, 3, 5, 127, 128, 129] {
        let wire = (0..len)
            .map(|id| node(id as u64))
            .collect::<Vec<_>>()
            .into_value()
            .unwrap();
        let Value::List(values) = wire else {
            panic!("expected list")
        };
        assert_eq!(values.capacity(), len);

        let decoded = Vec::<Node>::from_value(Value::List(values)).unwrap();
        assert_eq!(decoded.len(), len);
        assert_eq!(decoded.capacity(), len);
    }
}

#[test]
fn conversion_keeps_strict_fields_cases_identity_and_scalars() {
    let Value::Record { type_name, fields } = node(1).into_value().unwrap()
    else {
        panic!("expected record")
    };

    let mut unknown = fields.clone();
    unknown.insert("unknown".into(), Value::Null);
    assert!(
        Node::from_value(Value::Record {
            type_name: type_name.clone(),
            fields: unknown,
        })
        .is_err()
    );
    let mut missing = fields.clone();
    missing.remove("id");
    assert!(
        Node::from_value(Value::Record {
            type_name: type_name.clone(),
            fields: missing,
        })
        .is_err()
    );
    assert!(
        Node::from_value(Value::Record {
            type_name: "test.other/v1".into(),
            fields,
        })
        .is_err()
    );
    assert!(
        Content::from_value(Value::Variant {
            type_name: "test.allocation.content/v1".into(),
            case: "unknown".into(),
            value: Box::new(Value::Map(composition_compat::ValueMap::new())),
        })
        .is_err()
    );
    assert!(matches!(
        Vec::<f64>::from_value(Value::List(vec![Value::Float(f64::NAN)])),
        Err(Error::ValueType(_))
    ));
    assert!(vec![f64::INFINITY].into_value().is_err());
}
