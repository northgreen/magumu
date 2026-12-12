//! 解析器的隔离运行验证。
use super::RecordState as Record;
use super::*;
use std::io::{self, BufReader, Cursor, Read};

fn limits(chunk_bytes: usize) -> Limits {
    Limits {
        depth: 64,
        key_bytes: 1024,
        scalar_bytes: 128,
        chunk_bytes,
    }
}

#[derive(Default)]
struct Collector {
    bytes: Vec<u8>,
    keys: Vec<String>,
    maximum_chunk: usize,
}

impl Sink for Collector {
    fn consume(&mut self, token: Token<'_>) -> Result<()> {
        let bytes: &[u8] = match token {
            Token::BeginObject => b"{",
            Token::EndObject => b"}",
            Token::BeginArray => b"[",
            Token::EndArray => b"]",
            Token::Key { decoded, raw } => {
                self.keys.push(decoded.to_owned());
                self.bytes.push(b'"');
                self.bytes.extend_from_slice(raw);
                self.bytes.push(b'"');
                return Ok(());
            }
            Token::StringStart | Token::StringEnd => b"\"",
            Token::StringChunk(bytes) => {
                self.maximum_chunk = self.maximum_chunk.max(bytes.len());
                bytes
            }
            Token::Scalar(bytes) | Token::Raw(bytes) => bytes,
        };
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }
}

fn collect(
    bytes: &[u8],
    capacity: usize,
    chunk: usize,
) -> (Result<Record>, Collector) {
    let mut reader = BufReader::with_capacity(capacity, Cursor::new(bytes));
    let mut sink = Collector::default();
    let result = parse_record(&mut reader, &mut sink, limits(chunk));
    (result, sink)
}

fn random(seed: &mut u64) -> u64 {
    *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
    *seed
}

fn unicode(seed: &mut u64) -> String {
    let mut text = String::from("\"\\\n\r\t\u{0}汉字🦀");
    for _ in 0..(random(seed) % 80) {
        if let Some(character) =
            char::from_u32((random(seed) % 0x110000) as u32)
        {
            text.push(character);
        }
    }
    text
}

fn generated(seed: &mut u64, depth: usize) -> serde_json::Value {
    if depth == 0 {
        return serde_json::Value::String(unicode(seed));
    }
    if random(seed).is_multiple_of(2) {
        let mut map = serde_json::Map::new();
        for _ in 0..(random(seed) % 4) {
            map.insert(unicode(seed), generated(seed, depth - 1));
        }
        serde_json::Value::Object(map)
    } else {
        serde_json::Value::Array(
            (0..(random(seed) % 4))
                .map(|_| generated(seed, depth - 1))
                .collect(),
        )
    }
}

#[test]
fn generated_unicode_nested_roundtrips() {
    let mut seed = 20261212;
    for index in 0..240 {
        let value = serde_json::json!({"snapshot": generated(&mut seed, 5)});
        let mut input = serde_json::to_vec(&value).unwrap();
        input.push(b'\n');
        let chunk = index % 17 + 1;
        let (result, sink) = collect(&input, index % 13 + 1, chunk);
        assert_eq!(result.unwrap(), Record::Complete);
        assert_eq!(sink.bytes, input);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&sink.bytes).unwrap(),
            value
        );
        assert!(sink.maximum_chunk <= chunk);
    }
}

#[test]
fn generated_mutations_match_serde_grammar() {
    let mut seed = 20261213;
    for index in 0..2000 {
        let value = serde_json::json!({"field": generated(&mut seed, 3)});
        let mut bytes = serde_json::to_vec(&value).unwrap();
        let position = (random(&mut seed) as usize) % bytes.len();
        if index % 2 == 0 {
            bytes.remove(position);
        } else {
            let alphabet = b"{}[]\":,\\truefalsn0123-+.e \t\r\xff";
            bytes[position] =
                alphabet[(random(&mut seed) as usize) % alphabet.len()];
        }
        let expected = serde_json::from_slice::<serde_json::Value>(&bytes)
            .is_ok_and(|value| value.is_object());
        bytes.push(b'\n');
        let (result, sink) = collect(&bytes, index % 11 + 1, index % 7 + 1);
        if expected {
            assert_eq!(result.unwrap(), Record::Complete);
            assert_eq!(sink.bytes, bytes);
        } else {
            assert!(
                matches!(result, Err(Error::InvalidJson(_))),
                "accepted mutation: {bytes:?}"
            );
        }
    }
}

#[test]
fn escaped_keys_whitespace_surrogates_and_numbers_are_exact() {
    let input = concat!(
        " \t{\"\\uD83E\\uDD80\": \"汉\\uD834\\uDD1E字\",",
        "\"a\\tb\": [18446744073709551615,-0,1.25e+9999,",
        "-0.01E-25,true,false,null,{},[]]}\r\n"
    )
    .as_bytes();
    for capacity in 1..20 {
        for chunk in 1..18 {
            let (result, sink) = collect(input, capacity, chunk);
            assert_eq!(result.unwrap(), Record::Complete);
            assert_eq!(sink.bytes, input);
            assert_eq!(sink.keys, ["🦀", "a\tb"]);
            assert!(sink.maximum_chunk <= chunk);
        }
    }
}

#[test]
fn malformed_complete_records_fail() {
    let invalid = [
        "",
        "[]",
        "null",
        "{",
        "{\"a\":}",
        "{\"a\":1,}",
        "{\"a\":[1,]}",
        "{\"a\":01}",
        "{\"a\":+1}",
        "{\"a\":1.}",
        "{\"a\":1e}",
        "{\"a\":1e+}",
        "{\"a\":--1}",
        "{\"a\":NaN}",
        "{\"a\":truex}",
        "{\"a\":True}",
        "{\"a\":\"\\x\"}",
        "{\"a\":\"\\u12xz\"}",
        "{\"a\":\"\\uD800\"}",
        "{\"a\":\"\\uDC00\"}",
        "{\"a\":\"\\uD800\\u0041\"}",
        "{\"a\":\"\\uD800x\"}",
        "{\"a\":\"\t\"}",
        "{\"a\":1 2}",
        "{}{}",
        "{\"a\" 1}",
        "{a:1}",
        "{\"a\":1]",
        "{\"a\":[1}}",
        "{}\u{b}",
    ];
    for input in invalid {
        let input = format!("{input}\n");
        for capacity in 1..5 {
            assert!(
                matches!(
                    collect(input.as_bytes(), capacity, 2).0,
                    Err(Error::InvalidJson(_))
                ),
                "{input:?}"
            );
        }
    }
}

#[test]
fn invalid_utf8_including_overlong_surrogate_and_overflow_fails() {
    let sequences: &[&[u8]] = &[
        &[0x80],
        &[0xc0, 0xaf],
        &[0xe0, 0x80, 0x80],
        &[0xed, 0xa0, 0x80],
        &[0xf0, 0x80, 0x80, 0x80],
        &[0xf4, 0x90, 0x80, 0x80],
        &[0xf5, 0x80, 0x80, 0x80],
        &[0xc2],
        &[0xe2, 0x82],
        &[0xf0, 0x90, 0x80],
    ];
    for sequence in sequences {
        for key in [false, true] {
            let mut input = if key {
                b"{\"".to_vec()
            } else {
                b"{\"a\":\"".to_vec()
            };
            input.extend_from_slice(sequence);
            input.extend_from_slice(if key { b"\":0}\n" } else { b"\"}\n" });
            assert!(matches!(
                collect(&input, 1, 1).0,
                Err(Error::InvalidJson(_))
            ));
        }
    }
}

#[test]
fn every_unterminated_prefix_is_truncated() {
    let input = " {\"汉\":[\"🦀\\uD83E\\uDD80\",1.2e-3,true]}\r";
    for end in 1..=input.len() {
        assert_eq!(
            collect(&input.as_bytes()[..end], 1, 2).0.unwrap(),
            Record::Truncated,
            "prefix {end}"
        );
    }
    assert_eq!(collect(b"", 1, 1).0.unwrap(), Record::EndOfFile);
    assert_eq!(collect(b"garbage", 1, 1).0.unwrap(), Record::Truncated);
}

#[test]
fn records_and_bad_line_do_not_consume_successors() {
    let mut reader = BufReader::with_capacity(
        4096,
        Cursor::new(b"{}\n{\"a\":1}\n{bad}\n{}\n{\"tail\":\"xx"),
    );
    let mut sink = Collector::default();
    for _ in 0..2 {
        assert_eq!(
            parse_record(&mut reader, &mut sink, limits(3)).unwrap(),
            Record::Complete
        );
    }
    assert!(matches!(
        parse_record(&mut reader, &mut sink, limits(3)),
        Err(Error::InvalidJson(_))
    ));
    assert_eq!(
        parse_record(&mut reader, &mut sink, limits(3)).unwrap(),
        Record::Complete
    );
    assert_eq!(
        parse_record(&mut reader, &mut sink, limits(3)).unwrap(),
        Record::Truncated
    );
    assert_eq!(
        parse_record(&mut reader, &mut sink, limits(3)).unwrap(),
        Record::EndOfFile
    );
}

#[test]
fn duplicate_decoded_keys_are_delivered_to_sink() {
    let (result, sink) = collect(b"{\"a\":1,\"\\u0061\":2}\n", 1, 1);
    assert_eq!(result.unwrap(), Record::Complete);
    assert_eq!(sink.keys, ["a", "a"]);
    struct Unique;
    impl Sink for Unique {
        fn consume(&mut self, token: Token<'_>) -> Result<()> {
            if let Token::Key { decoded: "a", .. } = token {
                return Err(Error::Sink("unique key constraint".into()));
            }
            Ok(())
        }
    }
    assert!(matches!(
        parse_record(&mut Cursor::new(b"{\"a\":1}\n"), &mut Unique, limits(1)),
        Err(Error::Sink(_))
    ));
}

#[test]
fn explicit_limits_stop_growth() {
    for (input, bounded) in [
        (
            "{\"a\":[[]]}\n",
            Limits {
                depth: 2,
                ..limits(1)
            },
        ),
        (
            "{\"ab\":0}\n",
            Limits {
                key_bytes: 1,
                ..limits(1)
            },
        ),
        (
            "{\"a\":123}\n",
            Limits {
                scalar_bytes: 2,
                ..limits(1)
            },
        ),
        (
            "{}\n",
            Limits {
                chunk_bytes: 0,
                ..limits(1)
            },
        ),
    ] {
        assert!(matches!(
            parse_record(
                &mut Cursor::new(input),
                &mut Collector::default(),
                bounded
            ),
            Err(Error::Limit(_))
        ));
    }
    let mut reader = Cursor::new(b"{\"a\":[[]]}\n");
    assert_eq!(
        parse_record(
            &mut reader,
            &mut Collector::default(),
            Limits {
                depth: 3,
                ..limits(1)
            }
        )
        .unwrap(),
        Record::Complete
    );
}

#[test]
fn lazy_giant_string_keeps_only_reader_and_sink_chunks() {
    struct Counting {
        bytes: usize,
        maximum: usize,
    }
    impl Sink for Counting {
        fn consume(&mut self, token: Token<'_>) -> Result<()> {
            if let Token::StringChunk(bytes) = token {
                self.bytes += bytes.len();
                self.maximum = self.maximum.max(bytes.len());
            }
            Ok(())
        }
    }
    let size = 32 * 1024 * 1024;
    let input = Cursor::new(b"{\"body\":\"")
        .chain(io::repeat(b'x').take(size as u64))
        .chain(Cursor::new(b"\"}\n"));
    let mut reader = BufReader::with_capacity(4096, input);
    let mut sink = Counting {
        bytes: 0,
        maximum: 0,
    };
    assert_eq!(
        parse_record(&mut reader, &mut sink, limits(127)).unwrap(),
        Record::Complete
    );
    assert_eq!(sink.bytes, size);
    assert!(sink.maximum <= 127);
}

#[test]
fn input_and_sink_failures_are_propagated_immediately() {
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("read failure"))
        }
    }
    let mut reader = BufReader::new(Cursor::new(b"{\"a\":\"x").chain(Broken));
    assert!(matches!(
        parse_record(&mut reader, &mut Collector::default(), limits(1)),
        Err(Error::Io(_))
    ));
    struct BrokenSink;
    impl Sink for BrokenSink {
        fn consume(&mut self, _: Token<'_>) -> Result<()> {
            Err(Error::Sink("write failure".into()))
        }
    }
    let mut input = Cursor::new(b"{}\n{}\n");
    assert!(matches!(
        parse_record(&mut input, &mut BrokenSink, limits(1)),
        Err(Error::Sink(_))
    ));
    assert_eq!(input.position(), 1);
}
