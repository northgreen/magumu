//! 稳定名义DTO与受限Data的边界：数值、深度、能力拒绝及输出失败清理
use composition_compat::*;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::{cell::Cell, rc::Rc, sync::Arc};

mod original {
    use super::*;
    #[derive(ComponentValue, Clone, Debug, PartialEq)]
    #[component_value(name = "test.stable-node", version = 2)]
    pub struct Node {
        pub number: u64,
        pub next: Option<Box<Node>>,
    }
}
mod moved {
    use super::*;
    #[derive(ComponentValue, Debug, PartialEq)]
    #[component_value(name = "test.stable-node", version = 2)]
    pub struct Renamed {
        pub number: u64,
        pub next: Option<Box<Renamed>>,
    }
}
#[derive(ComponentValue, Debug, PartialEq)]
#[component_value(name = "test.stable-node", version = 3)]
struct NextVersion {
    number: u64,
    next: Option<Box<NextVersion>>,
}
#[derive(ComponentValue, Debug, PartialEq)]
#[component_value(name = "test.response", version = 1)]
enum Response {
    Empty,
    Failure { code: i64, raw: Data },
    Binary(Bytes),
}
#[derive(ComponentValue, Debug, PartialEq)]
struct DefaultIdentity<T> {
    value: T,
}

fn round_trip<T: ComponentValue + Clone + std::fmt::Debug + PartialEq>(
    value: T,
) {
    let wire = value.clone().into_value().unwrap();
    assert_eq!(T::from_value(wire).unwrap(), value);
}

#[test]
fn explicit_identity_survives_module_move_and_recursive_shapes_terminate() {
    let node = original::Node {
        number: u64::MAX,
        next: Some(Box::new(original::Node {
            number: 1,
            next: None,
        })),
    };
    let mut original_types = BTreeMap::new();
    let shape = original::Node::shape(&mut original_types);
    let mut moved_types = BTreeMap::new();
    assert_eq!(shape, moved::Renamed::shape(&mut moved_types));
    assert_eq!(original_types, moved_types);
    assert_eq!(original_types.len(), 1);
    assert_eq!(shape, Shape::Ref("test.stable-node/v2".into()));
    let wire = node.into_value().unwrap();
    let renamed = moved::Renamed::from_value(wire.clone()).unwrap();
    assert_eq!(renamed.number, u64::MAX);
    assert_eq!(renamed.next.unwrap().number, 1);
    assert!(NextVersion::from_value(wire).is_err());
}

#[test]
fn default_generic_identity_and_nominal_strictness_are_preserved() {
    let wire = DefaultIdentity { value: 7u64 }.into_value().unwrap();
    let Value::Record {
        type_name,
        mut fields,
    } = wire
    else {
        panic!()
    };
    assert_eq!(type_name, std::any::type_name::<DefaultIdentity<u64>>());
    assert!(
        DefaultIdentity::<u32>::from_value(Value::Record {
            type_name: type_name.clone(),
            fields: fields.clone()
        })
        .is_err()
    );
    fields.insert("unknown".into(), Value::Null);
    assert!(
        DefaultIdentity::<u64>::from_value(Value::Record { type_name, fields })
            .is_err()
    );
    for case in ["none", "some"] {
        assert!(
            Option::<()>::from_value(Value::Variant {
                type_name: "forged".into(),
                case: case.into(),
                value: Box::new(Value::Null)
            })
            .is_err()
        );
    }
}

#[test]
fn data_round_trip_preserves_empty_values_exact_integers_and_bytes() {
    let data = Data::List(vec![
        Data::Null,
        Data::Bool(true),
        Data::Integer(i64::MIN),
        Data::Integer(i64::MAX),
        Data::Unsigned(u64::MAX),
        Data::Float(-0.0),
        Data::String("文本".into()),
        Data::Bytes(vec![0, 255]),
        Data::Bytes(vec![]),
        Data::List(vec![]),
        Data::Map(BTreeMap::new()),
    ]);
    round_trip(data);
    let forged = Data::Map(BTreeMap::from([
        ("kind".into(), Data::String("Object".into())),
        ("type_name".into(), Data::String("test.response/v1".into())),
    ]));
    assert!(matches!(
        forged.clone().into_value().unwrap(),
        Value::Map(_)
    ));
    round_trip(forged);
    assert!(matches!(
        Bytes(vec![1, 2]).into_value().unwrap(),
        Value::Bytes(_)
    ));
    assert!(matches!(vec![1u8, 2].into_value().unwrap(), Value::List(_)));
    round_trip(Bytes(vec![]));
    assert!(Bytes::from_value(Value::List(vec![])).is_err());
}

#[test]
fn nested_data_rejects_nominal_values_and_nonfinite_floats() {
    let invalid = [
        Value::Record {
            type_name: "fake".into(),
            fields: composition_compat::ValueMap::new(),
        },
        Value::Variant {
            type_name: "fake".into(),
            case: "some".into(),
            value: Box::new(Value::Null),
        },
    ];
    for value in invalid {
        assert!(
            Data::from_value(Value::Map(composition_compat::ValueMap::from([
                ("nested".into(), value)
            ])))
            .is_err()
        );
    }
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(Data::Float(value).into_value().is_err());
        assert!(
            Data::from_value(Value::List(vec![Value::Float(value)])).is_err()
        );
        assert!(Data::Float(value).into_json().is_err());
    }
}

#[test]
fn data_and_json_boundaries_enforce_depth_and_json_has_no_bytes() {
    let mut data = Data::Null;
    let mut wire = Value::Null;
    let mut json = serde_json::Value::Null;
    for _ in 0..64 {
        data = Data::List(vec![data]);
        wire = Value::List(vec![wire]);
        json = serde_json::Value::Array(vec![json]);
    }
    assert!(data.clone().into_value().is_ok());
    assert!(Data::from_value(wire.clone()).is_ok());
    assert!(data.clone().into_json().is_ok());
    assert!(Data::from_json(json.clone()).is_ok());
    assert!(Data::List(vec![data.clone()]).into_value().is_err());
    assert!(Data::from_value(Value::List(vec![wire])).is_err());
    assert!(Data::List(vec![data]).into_json().is_err());
    assert!(Data::from_json(serde_json::Value::Array(vec![json])).is_err());
    assert!(Data::Bytes(vec![]).into_json().is_err());
    let external = serde_json::json!({
        "max": u64::MAX,
        "min": i64::MIN,
        "null": null,
        "list": [],
        "map": {}
    });
    let data = Data::from_json(external.clone()).unwrap();
    assert_eq!(data.into_json().unwrap(), external);
}

#[test]
fn nominal_enums_options_and_business_results_keep_layers() {
    let failure = Response::Failure {
        code: i64::MIN,
        raw: Data::Unsigned(u64::MAX),
    };
    let outcome: std::result::Result<Option<Response>, Response> = Err(failure);
    let wire = outcome.into_value().unwrap();
    assert!(matches!(
        &wire,
        Value::Variant { type_name, case, .. }
            if type_name == "Result" && case == "error"
    ));
    let decoded =
        <std::result::Result<Option<Response>, Response>>::from_value(wire)
            .unwrap();
    assert!(matches!(
        decoded,
        Err(Response::Failure {
            code: i64::MIN,
            raw: Data::Unsigned(u64::MAX)
        })
    ));
    assert_eq!(
        Option::<Data>::from_value(Some(Data::Null).into_value().unwrap())
            .unwrap(),
        Some(Data::Null)
    );
    assert_eq!(
        Option::<Data>::from_value(None::<Data>.into_value().unwrap()).unwrap(),
        None
    );
    let binary = Response::Binary(Bytes(vec![0, 255]));
    assert_eq!(
        Response::from_value(binary.into_value().unwrap()).unwrap(),
        Response::Binary(Bytes(vec![0, 255]))
    );
    let bad = Value::Variant {
        type_name: "test.response/v1".into(),
        case: "Unknown".into(),
        value: Box::new(Value::Map(composition_compat::ValueMap::new())),
    };
    assert!(Response::from_value(bad).is_err());
}

#[test]
fn standard_containers_preserve_shape_and_reject_bad_values() {
    round_trip([u64::MAX, 0]);
    round_trip(BTreeSet::from([1u64, u64::MAX]));
    round_trip(HashMap::from([("x".to_owned(), i64::MIN)]));
    round_trip(Rc::new("shared".to_owned()));
    round_trip(Arc::new(vec![1u64, 2]));
    round_trip(usize::MAX);
    round_trip(isize::MIN);
    assert!(<[u64; 2]>::from_value(Value::List(vec![])).is_err());
    assert!(
        BTreeSet::<u64>::from_value(vec![1u64, 1].into_value().unwrap())
            .is_err()
    );
    assert!(u8::from_value(Value::Unsigned(256)).is_err());
    assert!(u64::from_value(Value::Integer(-1)).is_err());
    assert!(i64::from_value(Value::Unsigned(u64::MAX)).is_err());
    assert!(f32::from_value(Value::Float(f64::MAX)).is_err());
}

struct DataEcho;
#[component_interface(namespace = "test", name = "data", version = 1)]
impl DataEcho {
    pub fn echo(&self, value: Data) -> Result<Data> {
        Ok(value)
    }
    pub fn invalid_output(&self) -> Result<Data> {
        Ok(Data::Float(f64::NAN))
    }
}

#[tokio::test]
async fn generated_dispatch_rejects_capabilities_and_bad_output() {
    tokio::task::LocalSet::new()
        .run_until(reject_capabilities())
        .await;
}

async fn reject_capabilities() {
    let executor = LocalExecutor::new();
    let handle = executor
        .endpoint(|_, _| Box::pin(async { Ok(Effect::read(Value::Null)) }))
        .unwrap();
    assert!(
        Data::from_value(Value::List(vec![Value::Handle(handle.clone())]))
            .is_err()
    );
    assert!(
        DataEcho
            .dispatch_portable("echo".into(), vec![Value::Handle(handle)])
            .await
            .is_err()
    );
    assert!(
        DataEcho
            .dispatch_portable("invalid_output".into(), vec![])
            .await
            .is_err()
    );
    executor.close().await.unwrap();
}

struct EffectService {
    cleaned: Rc<Cell<bool>>,
}
#[component_interface(namespace = "test", name = "bad-effect", version = 1)]
impl EffectService {
    pub fn acquire(&self) -> Result<TypedEffect<Data>> {
        let cleaned = self.cleaned.clone();
        Ok(TypedEffect::new(
            Data::Float(f64::NAN),
            Box::new(move |_| {
                Box::pin(async move {
                    cleaned.set(true);
                    Ok(())
                })
            }),
        ))
    }
}

#[tokio::test]
async fn generated_output_conversion_failure_keeps_undo_for_runtime_cleanup() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let cleaned = Rc::new(Cell::new(false));
            let observed_failure = Rc::new(Cell::new(false));
            let executor = LocalExecutor::new();
            let loader = Loader::new(executor.clone(), Interfaces::default());
            let runtime = composition_core::Runtime::new_local();
            let saved = cleaned.clone();
            let observed = observed_failure.clone();
            let object_executor = executor.clone();
            let component = loader
                .native(
                    Definition {
                        name: "bad-effect".into(),
                        backend: "native".into(),
                        source: String::new(),
                        inject: vec![],
                        provide: vec![],
                    },
                    move |context, _| {
                        let service = EffectService {
                            cleaned: saved.clone(),
                        };
                        let observed = observed.clone();
                        let object_executor = object_executor.clone();
                        Box::pin(async move {
                            let object = Rc::new(DataEcho)
                                .export(&object_executor, context.clone())?;
                            assert!(
                                Data::from_value(Value::Object(object.clone()))
                                    .is_err()
                            );
                            assert!(
                                DataEcho
                                    .dispatch_portable(
                                        "echo".into(),
                                        vec![Value::Object(object)]
                                    )
                                    .await
                                    .is_err()
                            );
                            let effect = service
                                .dispatch(context, "acquire".into(), vec![])
                                .await?;
                            observed.set(
                                effect.value.is_err() && effect.undo.is_some(),
                            );
                            Ok(effect)
                        })
                    },
                )
                .unwrap();
            runtime
                .insert(component, composition_core::View::default())
                .await
                .unwrap();
            runtime.settle().await.unwrap();
            runtime.shutdown().await.unwrap();
            executor.close().await.unwrap();
            assert!(observed_failure.get());
            assert!(cleaned.get());
        })
        .await;
}
