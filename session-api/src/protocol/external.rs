//! 外部领域值的显式字段投影，保留会话协议的名义身份。
use super::*;

macro_rules! external_struct {
    ($module:ident, $domain:ty, $name:literal, $version:literal,
     {$($field:ident: $ty:ty),* $(,)?}) => {
        mod $module {
            use super::*;
            #[derive(ComponentValue, PortableValue)]
            #[component_value(name = $name, version = $version)]
            pub struct Dto {
                $(pub $field: <$ty as ProtocolField>::Wire,)*
            }
        }
        impl ProtocolField for $domain {
            type Wire = $module::Dto;
            fn to_wire(self) -> composition_compat::Result<Self::Wire> {
                Ok($module::Dto {
                    $($field: ProtocolField::to_wire(self.$field)?,)*
                })
            }
            fn from_wire(dto: Self::Wire) -> composition_compat::Result<Self> {
                Ok(Self {
                    $($field: ProtocolField::from_wire(dto.$field)?,)*
                })
            }
        }
    };
}
macro_rules! external_units {
    ($module:ident, $domain:ty, $name:literal, $version:literal,
     [$($unit:ident),* $(,)?]) => {
        mod $module {
            use super::*;
            #[derive(ComponentValue, PortableValue)]
            #[component_value(name = $name, version = $version)]
            pub enum Dto { $($unit,)* }
        }
        impl ProtocolField for $domain {
            type Wire = $module::Dto;
            fn to_wire(self) -> composition_compat::Result<Self::Wire> {
                Ok(match self { $(Self::$unit => $module::Dto::$unit,)* })
            }
            fn from_wire(dto: Self::Wire) -> composition_compat::Result<Self> {
                Ok(match dto { $($module::Dto::$unit => Self::$unit,)* })
            }
        }
    };
}
pub(super) use {external_struct, external_units};

impl ProtocolField for magumu_model::settings::ThinkingMetadata {
    type Wire = magumu_knowledge::Thinking;
    fn to_wire(self) -> composition_compat::Result<Self::Wire> {
        use magumu_knowledge::Thinking as T;
        Ok(match self {
            Self::Off => T::Off,
            Self::Minimal => T::Minimal,
            Self::Low => T::Low,
            Self::Medium => T::Medium,
            Self::High => T::High,
        })
    }
    fn from_wire(value: Self::Wire) -> composition_compat::Result<Self> {
        use magumu_knowledge::Thinking as T;
        Ok(match value {
            T::Off => Self::Off,
            T::Minimal => Self::Minimal,
            T::Low => Self::Low,
            T::Medium => Self::Medium,
            T::High => Self::High,
        })
    }
}

external_struct!(usage, ModelUsage, "agent.model_usage", 2, {
    input: u64, output: u64, cache_read: Option<u64>,
    cache_write: Option<u64>, reasoning: Option<u64>,
});
external_struct!(credential_command, crate::credentials::CredentialCommand,
"agent.credential_command", 1, {
    argv: Vec<String>, timeout_ms: u64,
});
mod credential_source {
    use super::*;
    #[derive(ComponentValue, PortableValue)]
    #[component_value(name = "agent.credential_source", version = 1)]
    pub enum Dto {
        Literal(String),
        Command(<crate::credentials::CredentialCommand as ProtocolField>::Wire),
    }
}
impl ProtocolField for crate::credentials::CredentialSource {
    type Wire = credential_source::Dto;
    fn to_wire(self) -> composition_compat::Result<Self::Wire> {
        Ok(match self {
            Self::Literal(value) => credential_source::Dto::Literal(value),
            Self::Command(value) => {
                credential_source::Dto::Command(value.to_wire()?)
            }
        })
    }
    fn from_wire(value: Self::Wire) -> composition_compat::Result<Self> {
        Ok(match value {
            credential_source::Dto::Literal(value) => Self::Literal(value),
            credential_source::Dto::Command(value) => Self::Command(
                crate::credentials::CredentialCommand::from_wire(value)?,
            ),
        })
    }
}
external_units!(
    credential_failure,
    crate::credentials::CredentialFailure,
    "agent.credential_failure",
    1,
    [
        RegistryFull,
        MissingEnvironment,
        InvalidValue,
        Spawn,
        Exit,
        OutputLimit,
        Timeout,
        Read,
    ]
);

external_struct!(discovery, crate::discovery::DiscoverySettings,
"agent.discovery_settings", 1, {
    endpoint: String, max_bytes: u32, max_entries: u32, max_pages: u32,
});
