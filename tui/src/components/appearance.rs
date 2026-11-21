//! 高亮声明属于内容组件；样式赋值属于独立主题控制能力。二者不共享写入接口
use crate::scene::highlight::{Declaration, ResolvedTheme, Theme};
use composition_compat::{
    Contract, Effect, Error, GuestContext, InterfaceId, Method, Object, Result, Shape, Value,
};
use composition_core::BindingId;
use composition_host::Application;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::Arc,
};
use tokio::sync::watch;
mod source;
pub const HIGHLIGHTS: &str = "ui.highlights/v1";
pub const THEME: &str = "ui.theme/v1";
pub const CONTROL: &str = "ui.theme_control/v1";
#[derive(Default)]
struct State {
    source: Option<BindingId>,
    next: u64,
    declarations: BTreeMap<(BindingId, u64), Vec<Declaration>>,
    theme: Theme,
    resolved: Arc<ResolvedTheme>,
}
/// 只交给可信原生装配器；组件只能通过获授的契约访问声明或主题控制接口
#[derive(Clone)]
pub struct Appearance {
    source_dirty: Rc<std::cell::Cell<bool>>,
    state: Rc<RefCell<State>>,
    changes: watch::Sender<u64>,
}
impl Appearance {
    pub fn groups(&self, owner: BindingId) -> BTreeSet<String> {
        self.state
            .borrow()
            .declarations
            .iter()
            .filter(|((identity, _), _)| *identity == owner)
            .flat_map(|(_, groups)| groups.iter().map(|group| group.name.clone()))
            .collect()
    }
    pub fn theme(&self) -> Arc<ResolvedTheme> {
        self.state.borrow().resolved.clone()
    }
    fn notify(&self) {
        self.changes
            .send_modify(|version| *version = version.wrapping_add(1));
    }
    fn declare(&self, owner: BindingId, input: &str) -> Result<Effect> {
        if input.len() > 1_048_576 {
            return Err(foreign("高亮声明超过1MiB"));
        }
        let groups: Vec<Declaration> = serde_json::from_str(input).map_err(foreign)?;
        if groups.len() > 256 {
            return Err(foreign("一次最多声明256个高亮组"));
        }
        let mut names = BTreeSet::new();
        for group in &groups {
            group.validate().map_err(foreign)?;
            if !names.insert(&group.name) {
                return Err(foreign("批次中高亮组重复"));
            }
        }
        let key = {
            let mut state = self.state.borrow_mut();
            if state.declarations.values().map(Vec::len).sum::<usize>() + groups.len() > 4096 {
                return Err(foreign("高亮组声明总数超过4096"));
            }
            state.next = state.next.checked_add(1).ok_or(Error::Closed)?;
            let key = (owner, state.next);
            state.declarations.insert(key, groups);
            key
        };
        self.notify();
        let directory = self.clone();
        Ok(Effect::new(
            Value::Null,
            Box::new(move |_| {
                Box::pin(async move {
                    directory.state.borrow_mut().declarations.remove(&key);
                    directory.notify();
                    Ok(())
                })
            }),
        ))
    }
    async fn replace(&self, expected: u64, input: String) -> Result<Value> {
        let (theme, resolved) = Self::compile_theme(expected, input).await?;
        self.commit_theme(expected, theme, resolved)
    }
    async fn compile_theme(expected: u64, input: String) -> Result<(Theme, Arc<ResolvedTheme>)> {
        if input.len() > 8_388_608 {
            return Err(foreign("主题超过8MiB"));
        }
        let revision = expected.checked_add(1).ok_or(Error::Closed)?;
        tokio::task::spawn_blocking(move || {
            let theme: Theme = serde_json::from_str(&input).map_err(foreign)?;
            let resolved = theme.compile(revision).map_err(foreign)?;
            Ok::<_, Error>((theme, Arc::new(resolved)))
        })
        .await
        .map_err(foreign)?
    }
    fn commit_theme(
        &self,
        expected: u64,
        theme: Theme,
        resolved: Arc<ResolvedTheme>,
    ) -> Result<Value> {
        let revision = resolved.revision;
        let mut state = self.state.borrow_mut();
        let actual = state.resolved.revision;
        if expected != actual {
            return Err(Error::RevisionConflict { expected, actual });
        }
        state.theme = theme;
        state.resolved = resolved;
        drop(state);
        self.notify();
        Ok(Value::Unsigned(revision))
    }
}
fn foreign(error: impl std::fmt::Display) -> Error {
    Error::Script(error.to_string())
}
fn contract(name: &str, methods: Vec<(&str, Vec<Shape>, Shape)>) -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "ui".into(),
            name: name.into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: methods
            .into_iter()
            .map(|(name, arguments, output)| (name.into(), Method { arguments, output }))
            .collect(),
    }
}
pub fn highlights_contract() -> Contract {
    contract(
        "highlights",
        vec![
            ("declare", vec![Shape::String], Shape::Null),
            ("snapshot", vec![], Shape::String),
        ],
    )
}
pub fn theme_contract() -> Contract {
    contract("theme", vec![("snapshot", vec![], Shape::String)])
}
pub fn control_contract() -> Contract {
    contract(
        "theme_control",
        vec![(
            "replace",
            vec![
                Shape::Integer {
                    signed: false,
                    bits: 64,
                },
                Shape::String,
            ],
            Shape::Integer {
                signed: false,
                bits: 64,
            },
        )],
    )
}
pub async fn install(
    application: &Application,
    parent: &GuestContext,
    changes: watch::Sender<u64>,
) -> Result<Appearance> {
    let appearance = Appearance {
        source_dirty: Rc::new(std::cell::Cell::new(true)),
        state: Rc::new(RefCell::new(State::default())),
        changes,
    };
    let declarations = appearance.clone();
    application.provide_in(parent,highlights_contract(),vec![],move|owner,executor|{
        let directory=declarations.clone();Box::pin(async move{Object::export(&executor,owner,highlights_contract(),move|caller,method,mut args|{
            let directory=directory.clone();Box::pin(async move{match method.as_str(){
                "declare"=>{let _lease=caller.core_owner().pin_live().await?;let Value::String(input)=args.remove(0)else{unreachable!()};directory.declare(caller.identity(),&input)},
                "snapshot"=>{let state=directory.state.borrow();let groups=state.declarations.values().flatten().collect::<Vec<_>>();let missing=state.resolved.unassigned(groups.iter().copied());Ok(Effect::read(Value::String(serde_json::json!({"groups":groups,"unassigned":missing}).to_string())))},
                _=>Err(Error::UnknownMethod(method)),
            }})
        })})
    }).await?;
    let colors = appearance.clone();
    application.provide_bundle_in(parent,vec![theme_contract(),control_contract()],vec![],move|owner,executor|{
        let colors=colors.clone();Box::pin(async move{
            let snapshot=colors.clone();let read=Object::export(&executor,owner.clone(),theme_contract(),move|_,_,_|{let snapshot=snapshot.clone();Box::pin(async move{let state=snapshot.state.borrow();Ok(Effect::read(Value::String(serde_json::json!({"revision":state.resolved.revision,"theme":state.theme}).to_string())))})})?;
            let write=Object::export(&executor,owner,control_contract(),move|_,_,mut args|{let colors=colors.clone();Box::pin(async move{let Value::Unsigned(expected)=args.remove(0)else{unreachable!()};let Value::String(input)=args.remove(0)else{unreachable!()};Ok(Effect::read(colors.replace(expected,input).await?))})})?;
            Ok(vec![read,write])
        })
    }).await?;
    Ok(appearance)
}
