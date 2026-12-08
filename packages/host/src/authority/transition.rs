//! Manager与Graph共用同一状态迁移事务；观察取消保留解除旧权威冻结的责任
use super::*;
use crate::Scope;

/// 单个稳定权威的迁移责任；正常路径显式finish/abort，Drop只兜底取消观察
pub struct Transition {
    application: Application,
    /// 领域权威名称
    pub name: String,
    /// 与业务服务同时替换的完整迁移协议名称
    pub protocol: String,
    source: Object,
    old_scope: Scope,
    staged: Option<(Scope, Object)>,
    inputs: Rc<RefCell<Option<Scope>>>,
    frozen: bool,
    revision: u64,
}
impl Transition {
    /// 从真实旧提供者导出检查全部必需sidecar，创建持有旧协议的短Scope
    pub async fn discover(
        app: &Application,
        offered: &[String],
    ) -> Result<Vec<Self>> {
        require_migration_protocols(app, offered).await?;
        let mut transitions = Vec::new();
        for protocol in offered {
            let Some(name) = protocol
                .strip_prefix("composition.authority_")
                .and_then(|name| name.strip_suffix("/v1"))
            else {
                continue;
            };
            match app.provider(protocol).await {
                Ok(Some(_)) => {}
                Ok(None) | Err(Error::UnknownInterface(_)) => continue,
                Err(error) => return Err(error),
            }
            let scope = app
                .scope_root("authority.prepare", vec![protocol.clone()])
                .await?;
            let facade = scope.require(protocol).await?;
            let Value::Object(source) = facade
                .invoke(&scope.context(), "continuity", vec![])
                .await?
            else {
                return Err(Error::InvalidDefinition(
                    "authority连续性不是受管Object".into(),
                ));
            };
            let status = AuthorityStatus::from_value(
                source.invoke(&scope.context(), "status", vec![]).await?,
            )?;
            transitions.push(Self {
                application: app.clone(),
                name: name.into(),
                protocol: protocol.clone(),
                source,
                old_scope: scope,
                staged: None,
                inputs: Rc::new(RefCell::new(None)),
                frozen: false,
                revision: status.revision,
            });
        }
        Ok(transitions)
    }

    /// 返回候选准备时显式注入的原连续性能力，不重签发owner
    pub fn capability(&self) -> (String, Object) {
        (format!("authority:{}", self.name), self.source.clone())
    }

    /// 让导入调用的委托租约随真实候选工厂保活至整树清理结束。
    ///
    /// 状态服务会保存输入能力；迁移观察结束不能关闭其调用Scope。
    /// 此保活只延长资源责任，不更改调用者目录或撤权检查。
    pub fn retain_inputs(
        &self,
        assembly: crate::PreparedAssembly,
    ) -> crate::PreparedAssembly {
        assembly.retain(self.inputs.clone())
    }

    /// 在候选view解析新门面，依次冻结、排空、导出、验证、导入
    ///
    /// 任何阶段失败仍保留解除旧冻结责任；调用方须等待abort再返回普通失败
    pub async fn transfer(
        &mut self,
        view: composition_core::View,
    ) -> Result<()> {
        let discovery = self
            .application
            .scope_view(
                "authority.candidate-discovery",
                vec![self.protocol.clone()],
                view.clone(),
            )
            .await?;
        let candidate = discovery.require(&self.protocol).await?;
        // 保存输入的资源Scope不能依赖候选发现：提供者退役会先冻结依赖者，
        // 但旧门面的逆操作仍须使用已导入能力。只让工厂清理边界释放它。
        let scope = self
            .application
            .scope_view("authority.candidate-inputs", vec![], view)
            .await?;
        discovery.close().await?;
        // import可能保存能力后返回错误；失败候选的逆操作也需要同一租约。
        *self.inputs.borrow_mut() = Some(scope.clone());
        self.frozen = true;
        self.source
            .invoke(
                &self.old_scope.context(),
                "quiesce",
                vec![self.revision.into_value()?],
            )
            .await?;
        let drained = AuthorityStatus::from_value(
            self.source
                .invoke(&self.old_scope.context(), "drain", vec![])
                .await?,
        )?;
        if !drained.quiesced
            || drained.in_flight != 0
            || drained.revision != self.revision
        {
            return Err(Error::InvalidOperation(
                "authority drain未达到冻结边界".into(),
            ));
        }
        let envelope = self
            .source
            .invoke(&self.old_scope.context(), "export_state", vec![])
            .await?;
        let state = AuthorityState::from_value(envelope.clone())?;
        if state.revision != self.revision {
            return Err(Error::InvalidOperation(
                "authority导出revision已改变".into(),
            ));
        }
        for method in ["validate_state", "import_state"] {
            let status = AuthorityStatus::from_value(
                candidate
                    .invoke(&scope.context(), method, vec![envelope.clone()])
                    .await?,
            )?;
            if !status.quiesced
                || status.in_flight != 0
                || status.revision != self.revision
            {
                return Err(Error::InvalidOperation(format!(
                    "authority {method}未确认冻结状态"
                )));
            }
        }
        self.staged = Some((scope, candidate));
        Ok(())
    }

    /// 发现提交成功后恢复新门面，核对修订精确推进一次再释放冻结责任
    pub async fn finish(&mut self) -> Result<()> {
        let (scope, candidate) = self.staged.as_ref().ok_or_else(|| {
            Error::InvalidOperation("authority没有已导入候选".into())
        })?;
        let status = AuthorityStatus::from_value(
            candidate
                .invoke(
                    &scope.context(),
                    "resume",
                    vec![self.revision.into_value()?],
                )
                .await?,
        )?;
        if status.quiesced || status.revision != self.revision + 1 {
            return Err(Error::InvalidOperation(
                "authority cutover后未成功resume".into(),
            ));
        }
        self.frozen = false;
        Ok(())
    }

    /// 等待旧权威解除冻结及本次 abort 调用的 Scope 关闭
    ///
    /// 未冻结时幂等成功；prepare/candidate Scope 仍由 Transition 持有，
    /// 释放 Transition 时才请求回收，不保证本方法返回时已全部排空
    pub async fn abort(&mut self) -> Result<()> {
        if !self.frozen {
            return Ok(());
        }
        let scope = self
            .application
            .scope_root("authority.abort", vec![])
            .await?;
        let result = self
            .source
            .invoke(
                &scope.context(),
                "abort",
                vec![Value::Unsigned(self.revision)],
            )
            .await;
        let cleanup = scope.close().await;
        result?;
        cleanup?;
        self.frozen = false;
        Ok(())
    }
}

/// 从旧组件的真实导出反查迁移协议，未知产品也不能靠省略sidecar绕过迁移
async fn require_migration_protocols(
    app: &Application,
    offered: &[String],
) -> Result<()> {
    let snapshot = app.status().await?;
    let interfaces = app.interfaces();
    for service in offered {
        let Some(binding) = app.provider(service).await? else {
            continue;
        };
        let Some(owner) = snapshot.get(binding.fiber) else {
            continue;
        };
        for key in &owner.provided {
            let Some(protocol) = interfaces.name_for(*key) else {
                continue;
            };
            if protocol.starts_with("composition.authority_")
                && protocol.ends_with("/v1")
                && !offered.contains(&protocol)
            {
                return Err(Error::InvalidDefinition(format!(
                    "替换状态服务{service}必须同时提供迁移协议{protocol}"
                )));
            }
        }
    }
    Ok(())
}
impl Drop for Transition {
    fn drop(&mut self) {
        if !self.frozen {
            return;
        }
        let (app, source, revision) =
            (self.application.clone(), self.source.clone(), self.revision);
        tokio::task::spawn_local(async move {
            if let Ok(scope) = app.scope_root("authority.abort", vec![]).await {
                let _ = source
                    .invoke(
                        &scope.context(),
                        "abort",
                        vec![Value::Unsigned(revision)],
                    )
                    .await;
                let _ = scope.close().await;
            }
        });
    }
}
