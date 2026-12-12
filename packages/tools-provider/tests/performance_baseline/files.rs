//! A new path resets the bounded line index without copying the file.
use super::{
    performance::{Report, WARMUP},
    support::Environment,
};
use serde_json::{Value, json};
use std::{io::Write, path::Path, time::Instant};

pub async fn collect(report: &mut Report, env: &Environment, bytes: usize) {
    let mut path = env.root.path().join("source");
    write_fixture(&path, bytes);
    let total = bytes / 64;
    for (position, start) in [("first", 1), ("deep", total - 199)] {
        for round in 0..report.samples + WARMUP {
            let name = format!("{bytes}-{position}-{round}.txt");
            let next = env.root.path().join(&name);
            std::fs::rename(&path, &next).unwrap();
            path = next;
            let id = format!("file.read.{bytes}.{position}");
            let args = json!({"path": name, "start_line": start, "limit":100});
            let (ns, cold) = read(env, args.clone()).await;
            verify(&cold, start);
            report.record(round, &format!("{id}.cold"), ns, "bytes", 6400);
            let (ns, warm) = read(env, args).await;
            verify(&warm, start);
            assert_eq!(warm, cold, "same path and version preserve the page");
            report.record(round, &format!("{id}.warm"), ns, "bytes", 6400);
            let (ns, cursor) = read(
                env,
                json!({
                    "path": name, "cursor": warm["next"], "limit":100,
                }),
            )
            .await;
            verify(&cursor, start + 100);
            report.record(round, &format!("{id}.cursor"), ns, "bytes", 6400);
        }
    }
    std::fs::remove_file(path).unwrap();
}

async fn read(env: &Environment, args: Value) -> (u64, Value) {
    let invocation = env.invocation("fs.read", args);
    let capabilities = env.capabilities.clone();
    let start = Instant::now();
    let output = env.executor.execute(invocation, capabilities).await;
    let ns = u64::try_from(start.elapsed().as_nanos()).unwrap();
    let output = output.expect("managed executor call").expect("file read");
    (ns, output.value.into_json().expect("file read JSON result"))
}

fn verify(output: &Value, start: usize) {
    assert_eq!(output["start_line"], start);
    assert_eq!(output["end_line"], start + 99);
    assert_eq!(output["lines"], 100);
    assert_eq!(output["bytes"], 6400);
    let text = output["text"].as_str().expect("UTF-8 page");
    assert_eq!(text.len(), 6400);
    let expected = (start..start + 100).map(line).collect::<String>();
    assert_eq!(text, expected, "exact ordinal, payload and page length");
}

fn line(ordinal: usize) -> String {
    let seed = (ordinal as u64)
        .wrapping_mul(6364136223846793005)
        .wrapping_add(20261212);
    let mut text = format!("{ordinal:08} seed={seed:016x} ");
    while text.len() < 63 {
        text.push(char::from(b'a' + (seed % 26) as u8));
    }
    text.push('\n');
    assert_eq!(text.len(), 64);
    text
}

fn write_fixture(path: &Path, bytes: usize) {
    let mut writer =
        std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    for ordinal in 1..=bytes / 64 {
        writer.write_all(line(ordinal).as_bytes()).unwrap();
    }
    writer.flush().unwrap();
    assert_eq!(writer.get_ref().metadata().unwrap().len(), bytes as u64);
}
