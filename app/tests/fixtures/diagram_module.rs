//! 固定宿主运行后编译的未知renderer；仅通过公开DTO与稳定ABI导出。
use composition_native::{
    sdk::{Module, NativeEffect},
    typed::NativeValue,
};
use magumu_tui::diagram::{self, Reply, Request, Row};

fn module() -> Module {
    Module::new(diagram::contract(), |_, name, mut args| {
        Box::pin(async move {
            if name != "render" {
                return Err("unknown renderer method".into());
            }
            let request = Request::from_wire(args.remove(0))?;
            let texts = if request.options.source_detail {
                request
                    .source
                    .lines()
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            } else {
                vec!["LATE_DIAGRAM_VERSION".into()]
            };
            let columns = texts
                .iter()
                .map(|text| text.len() as u32)
                .max()
                .unwrap_or(0);
            let group = if request.options.source_detail {
                "diagram.source"
            } else {
                "diagram.text"
            };
            let reply = Reply {
                generation: request.generation,
                backend: "late-native-renderer".into(),
                rows: texts
                    .into_iter()
                    .map(|text| Row {
                        text,
                        group: group.into(),
                    })
                    .collect(),
                columns,
                source_detail: request.options.source_detail,
                failure: None,
                diagnostic: String::new(),
            };
            Ok(NativeEffect::read(reply.into_wire()?))
        })
    })
}
composition_native::export_module!(module);
