//! Lua工具沿已有语言后端准备，每次调用拥有独立的core受限执行树。
mod execution;
use super::{Directory, Registration, Tool, ToolContext};
use crate::{Error, Result, ToolOutput, ToolSpec};
use composition_compat::portable::{CallContext, ServiceRef};
use composition_compat::{Data, LocalFuture, component_interface};
use composition_host::Application;
use serde_json::Value;
use std::{cell::RefCell, rc::Rc};

/// app创建的装配句柄；语言后端由同一宿主显式安装。
#[derive(Clone)]
pub struct LuaTools {
    application: Application,
    directory: Directory,
}
impl LuaTools {
    pub fn in_application(
        application: Application,
        directory: Directory,
    ) -> Self {
        Self {
            application,
            directory,
        }
    }
    /// 发布独立登记能力，普通工具执行能力无法反向取得它。
    pub fn registrar(&self) -> Registrar {
        Registrar(self.clone())
    }
    /// 可信外围可在自身受管动作内准备并持有原生注册回执。
    pub async fn register(
        &self,
        spec: ToolSpec,
        source: String,
    ) -> Result<Registration> {
        require_parent(&self.application)?;
        if source.len() > crate::lua::MAX_LUA_SOURCE_BYTES {
            return Err(Error::Configuration(
                "Lua tool source exceeds 128KiB".into(),
            ));
        }
        let source = format!(
            r#"local tool = (function()
{source}
end)()
return function(ctx)
    local input = ctx:call('tool.input/v2', nil)
    local result = tool(input, ctx)
    ctx:call('tool.output/v2', result)
end"#
        );
        let compiled = self
            .application
            .prepare_language(
                "lua",
                2,
                composition_compat::language::Prepare {
                    name: spec.name.clone(),
                    source,
                    options: Data::Map(Default::default()),
                    limits: composition_compat::language::Limits::tool(),
                },
            )
            .await
            .map_err(foreign_error)?;
        // 这里只接收有效声明，策略权威及准备后复核由外围登记动作持有。
        self.directory.register(
            spec,
            LuaTool {
                application: self.application.clone(),
                compiled,
            },
        )
    }
}

pub struct Registrar(LuaTools);
#[component_interface(
    namespace = "tools",
    name = "lua_registrar",
    version = 1,
    portable
)]
impl Registrar {
    /// 源码准备只编译语法，真正顶层求值留到独立调用实例。
    pub async fn register(
        &self,
        ctx: CallContext,
        spec: ToolSpec,
        source: String,
    ) -> composition_compat::Result<Result<ServiceRef<Receipt>>> {
        let registration = match self.0.register(spec, source).await {
            Ok(registration) => registration,
            Err(error) => return Ok(Err(error)),
        };
        Ok(Ok(ServiceRef::new(ctx.publish(Rc::new(Receipt {
            generation: registration.generation(),
            registration: RefCell::new(Some(registration)),
        }))?)?))
    }
}

/// 持有精确注册代次，撤销与调用排空责任分离。
pub struct Receipt {
    generation: u64,
    registration: RefCell<Option<Registration>>,
}
#[component_interface(
    namespace = "tools",
    name = "lua_registration",
    version = 1,
    portable
)]
impl Receipt {
    pub fn generation(&self) -> composition_compat::Result<u64> {
        Ok(self.generation)
    }
    pub fn revoke(&self) -> composition_compat::Result<()> {
        self.registration.borrow_mut().take();
        Ok(())
    }
}
struct LuaTool {
    application: Application,
    compiled: composition_host::language::Compiled,
}
impl Tool for LuaTool {
    fn execute(
        &self,
        context: ToolContext,
        args: Value,
    ) -> LocalFuture<Result<ToolOutput>> {
        let app = self.application.clone();
        let compiled = self.compiled.clone();
        Box::pin(async move {
            context.cancelled()?;
            let parent = require_parent(&app)?;
            let scope = app
                .scope_in(&parent, "lua-tool-call", vec![])
                .await
                .map_err(foreign_error)?;
            let result =
                execution::execute(&app, &scope, compiled, &context, args)
                    .await;
            // 取消、超时和正常返回统一先排空整棵调用树。
            let drained = execution::drain(&app.runtime(), scope.id()).await;
            let closed = scope.close().await.map_err(foreign_error);
            drained?;
            closed?;
            context.cancelled()?;
            ToolContext::output(result?)
        })
    }
}
fn require_parent(
    app: &Application,
) -> Result<composition_compat::GuestContext> {
    composition_compat::active_context()
        .filter(|parent| parent.belongs_to(&app.runtime()))
        .ok_or_else(|| {
            Error::Protocol(
            "Lua tools require an active managed caller in their application"
                .into())
        })
}
fn foreign_error(error: composition_compat::Error) -> Error {
    match error {
        composition_compat::Error::Script(message) => Error::Language {
            backend: "luajit".into(),
            message,
        },
        other => Error::Protocol(other.to_string()),
    }
}
