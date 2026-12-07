//! 全产品控制能力：枚举真实服务，返回对象始终继承主体撤销链
use crate::Application;
use composition_compat::{
    CapabilityGrant, ComponentValue, Contract, Effect, ExportObject,
    GuestContext, Object, Result, Value, component_interface,
};
use std::rc::Rc;

/// 产品目录项；描述可存在而provider为空，枚举不授予服务调用权限
#[derive(Clone, ComponentValue)]
#[component_value(name = "composition.product.service", version = 1)]
pub struct ProductService {
    /// 应用唯一目录登记的完整契约
    pub contract: Contract,
    /// 当前可发现提供者的诊断身份
    pub provider: Option<String>,
    /// 对应提供者的激活代次
    pub epoch: Option<u64>,
}

/// 经宿主显式批准的产品发现与open能力，不由普通Kernel自动授予
pub struct ProductControl {
    application: Application,
    owner: GuestContext,
    grant: CapabilityGrant,
}
impl ProductControl {
    /// 仅宿主在明确批准后签发，所有返回能力绑定同一个撤销链
    pub fn approve(
        application: Application,
        owner: GuestContext,
        grant: CapabilityGrant,
    ) -> Result<Object> {
        grant.check()?;
        let context =
            owner.with_interfaces(owner.interfaces().guarded(grant.clone())?);
        Rc::new(Self {
            application: application.clone(),
            owner,
            grant,
        })
        .export(&application.executor(), context)
    }
}
#[component_interface(
    namespace = "composition",
    name = "product_control",
    version = 1
)]
impl ProductControl {
    /// 在稳定发现修订内枚举真实服务，await后复核撤权与修订
    pub async fn services(&self) -> Result<Vec<ProductService>> {
        self.grant.check()?;
        let revision = self.application.runtime().discovery_revision().await?;
        let mut entries = Vec::new();
        for contract in self.application.interfaces().contracts() {
            let binding =
                self.application.provider(&contract.interface.key()).await?;
            entries.push(ProductService {
                contract,
                provider: binding.map(|binding| format!("{:?}", binding.fiber)),
                epoch: binding.map(|binding| binding.epoch),
            });
        }
        self.grant.check()?;
        let actual = self.application.runtime().discovery_revision().await?;
        if actual != revision {
            return Err(composition_compat::Error::RevisionConflict {
                expected: revision,
                actual,
            });
        }
        Ok(entries)
    }

    /// 为实际服务建立主体归属的Scope，撤权后旧代理也不能继续调用
    pub async fn open(&self, interface: String) -> Result<Value> {
        self.grant.check()?;
        let scope = self
            .application
            .scope_in(
                &self.owner,
                format!("product:{interface}"),
                vec![interface.clone()],
            )
            .await?;
        let interfaces =
            scope.context().interfaces().guarded(self.grant.clone())?;
        let context = scope.context().with_interfaces(interfaces);
        let source = context.require_object(&interface).await?;
        self.grant.check()?;
        let contract = source.contract().clone();
        let proxy = Object::export(
            &self.application.executor(),
            context.clone(),
            contract,
            move |_, method, arguments| {
                forward_product(
                    source.clone(),
                    context.clone(),
                    method,
                    arguments,
                )
            },
        )?;
        proxy
            .retain(&self.application.executor(), scope.context(), scope)
            .map(Value::Object)
    }
}

fn forward_product(
    source: Object,
    context: GuestContext,
    method: String,
    arguments: Vec<Value>,
) -> composition_compat::LocalFuture<Result<Effect>> {
    Box::pin(async move {
        Ok(Effect::read(
            source.invoke(&context, &method, arguments).await?,
        ))
    })
}
