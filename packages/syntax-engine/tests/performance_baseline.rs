//! Offline grammar initialization and result-cache hit/miss measurements.
#[path = "../../test-support/performance.rs"]
mod performance;
use magumu_syntax_engine::Highlighter;
use performance::{Report, WARMUP, timed};

#[test]
#[ignore = "business-samples-v2 producer; run alone with --test-threads=1"]
fn performance_algorithms() {
    let mut report = Report::new("syntax-algorithms-20261212-v1");
    for lines in [100, 1000] {
        collect(&mut report, lines);
    }
    report.finish(serde_json::json!({
        "source_lines": [100, 1000], "language": "rust",
        "seed_schedule": "round modulo 1000",
        "cold": "new Highlighter; grammar and result cache empty",
        "warm": "same Highlighter and identical source; result-cache hit",
        "miss": "same Highlighter; grammar warm; changed source",
        "resource": "returned span UTF-8 bytes, excluding line separators",
        "max_source_bytes": 64000,
    }));
}

fn source(lines: usize, seed: usize) -> String {
    (0..lines)
        .map(|index| {
            format!(
                "pub fn item_{index:04}() -> u64 {{ {}u64 }}\n",
                (index as u64)
                    .wrapping_mul(1664525)
                    .wrapping_add(seed as u64),
            )
        })
        .collect()
}

fn collect(report: &mut Report, lines: usize) {
    for round in 0..report.samples + WARMUP {
        if round % 10 == 0 {
            eprintln!("syntax {lines}: sample {round}/{}", report.samples);
        }
        let source = source(lines, round % 1000);
        assert!(source.len() <= 64000, "source stays in syntax budget");
        let engine = Highlighter::default();
        let (ns, cold) = timed(|| engine.code(&source, "rust"));
        let bytes = verify(&source, &cold, lines);
        report.record(
            round,
            &format!("syntax.grammar_cold.{lines}"),
            ns,
            "bytes",
            bytes,
        );
        let (ns, warm) = timed(|| engine.code(&source, "rust"));
        assert_eq!(
            serde_json::to_value(&warm).unwrap(),
            serde_json::to_value(&cold).unwrap(),
            "cached syntax spans"
        );
        assert_eq!(verify(&source, &warm, lines), bytes);
        report.record(
            round,
            &format!("syntax.cache_hit.{lines}"),
            ns,
            "bytes",
            bytes,
        );
        let changed = source.replace("pub fn", "pub unsafe fn");
        assert!(changed.len() <= 64000);
        let (ns, miss) = timed(|| engine.code(&changed, "rust"));
        let bytes = verify(&changed, &miss, lines);
        report.record(
            round,
            &format!("syntax.cache_miss.{lines}"),
            ns,
            "bytes",
            bytes,
        );
        drop((cold, warm, miss, engine));
    }
}

fn verify(
    source: &str,
    output: &[magumu_tool_presenter::document::DocumentLine],
    lines: usize,
) -> u64 {
    assert_eq!(output.len(), lines);
    let mut bytes = 0;
    let mut highlighted = false;
    for (original, rendered) in source.lines().zip(output) {
        let text = rendered
            .spans
            .iter()
            .map(|span| span.text.as_str())
            .collect::<String>();
        assert_eq!(text, original, "syntax preserves exact source text");
        bytes += text.len() as u64;
        highlighted |= rendered.spans.iter().any(|span| {
            span.style.groups.iter().any(|group| {
                group.starts_with("syntax.") && group != "syntax.plain"
            })
        });
    }
    assert!(highlighted, "grammar produces semantic highlight groups");
    bytes
}
