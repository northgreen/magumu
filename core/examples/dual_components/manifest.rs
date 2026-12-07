//! 从同源工厂声明生成 Manager 可读取的 native assembly 清单
use composition_compat::{
    assembly::AssemblyInstance, portable::assembly::PortableAssembly,
};
use composition_dual_components::{Deployment, DeploymentInputs};
use serde::Serialize;
use std::path::Path;

#[derive(Serialize)]
struct Manifest<'a> {
    name: &'a str,
    backend: &'a str,
    path: &'a Path,
    target: Target,
}
#[derive(Serialize)]
struct Target {
    kind: &'static str,
    #[serde(flatten)]
    assembly: AssemblyInstance,
}

pub(super) fn write(
    library: &Path,
    output: &Path,
    inputs: DeploymentInputs,
) -> super::Outcome {
    // canonicalize同时验证用户指定的实际模块位置；生成文件不猜测target路径
    let library = library.canonicalize()?;
    let prepared = Deployment::prepare_portable(inputs)?;
    let manifest = Manifest {
        name: "dual-components",
        backend: "native",
        path: &library,
        target: Target {
            kind: "assembly",
            assembly: AssemblyInstance {
                definition: Box::new(prepared.definition().clone()),
                inputs: prepared.inputs().clone(),
            },
        },
    };
    let mut text = serde_json::to_string_pretty(&manifest)?;
    text.push('\n');
    std::fs::write(output, text)?;
    println!("Manager 清单：{}", output.canonicalize()?.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::ComponentValue;

    #[test]
    fn manifest_serializes_real_definition_and_inputs_without_activation() {
        let prepared =
            Deployment::prepare_portable(super::super::inputs()).unwrap();
        let manifest = Manifest {
            name: "dual-components",
            backend: "native",
            path: Path::new("/explicit/module.so"),
            target: Target {
                kind: "assembly",
                assembly: AssemblyInstance {
                    definition: Box::new(prepared.definition().clone()),
                    inputs: prepared.inputs().clone(),
                },
            },
        };
        let json = serde_json::to_value(&manifest).unwrap();
        assert_eq!(json["backend"], "native");
        assert_eq!(json["target"]["kind"], "assembly");
        let target = &json["target"];
        let definition = &target["definition"];
        assert_eq!(definition["provides"][0]["interface"]["name"], "greeter");
        assert_eq!(
            definition["children"][0]["definition"]["provides"][0]["interface"]
                ["name"],
            "echo"
        );
        let mut instance = target.clone();
        instance.as_object_mut().unwrap().remove("kind");
        let restored: AssemblyInstance =
            serde_json::from_value(instance).unwrap();
        restored.definition.validate(&restored.inputs).unwrap();
        let inputs = DeploymentInputs::from_value(restored.inputs).unwrap();
        assert_eq!(inputs.greeter.prefix, "echo:");
        assert_eq!(inputs.echo.greeter_name, "greeter");
        assert!(inputs.echo.with_child);
        assert_eq!(
            serde_json::to_value(restored.definition).unwrap(),
            serde_json::to_value(prepared.definition()).unwrap(),
        );
    }
}
