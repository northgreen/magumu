//! 语义协议、HTTP编码与纯知识校验；连接、授权和执行作用域由宿主持有。
use composition_compat::ComponentValue;
use serde::Deserialize;
use std::collections::BTreeSet;

/// 显式向量请求；调用前由宿主完成费用准入和 Provider 配额获取。
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.embed_request", version = 1)]
pub struct EmbedRequest {
    /// 已配置 Provider 名称，不包含凭据。
    pub provider: String,
    /// 与 Provider 同 origin 的能力端点。
    pub endpoint: String,
    /// 语义模型身份。
    pub model: String,
    /// 期望向量维度。
    pub dimensions: u32,
    /// 冻结绑定代次。
    pub generation: u64,
    /// 已授权且有界的输入正文。
    pub text: String,
}

/// 向量响应；通过身份、维度、有限非零值校验后才可发布索引。
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.embed_reply", version = 1)]
pub struct EmbedReply {
    /// 返回模型身份。
    pub model: String,
    /// 请求对应代次。
    pub generation: u64,
    /// 组件协议使用 f64，持久索引转换后仍须校验。
    pub vector: Vec<f64>,
    /// 向量输入用量；内置 HTTP 实现取 usage.prompt_tokens。
    pub input_tokens: u64,
}

/// 只携带已授权候选正文的重排请求，远端只能排列给定候选。
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.rerank_request", version = 1)]
pub struct RerankRequest {
    /// 已配置 Provider 名称。
    pub provider: String,
    /// 与 Provider 同 origin 的能力端点。
    pub endpoint: String,
    /// 重排模型身份。
    pub model: String,
    /// 冻结绑定代次。
    pub generation: u64,
    /// 有界查询文本。
    pub query: String,
    /// 已完成类型、范围、去重和权限过滤的候选。
    pub documents: Vec<String>,
}

/// 返回候选位置的重排结果；输出前由宿主复核知识修订与实时授权。
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.rerank_reply", version = 1)]
pub struct RerankReply {
    /// 返回模型身份。
    pub model: String,
    /// 请求对应代次。
    pub generation: u64,
    /// 原 documents 内的位置顺序。
    pub order: Vec<u32>,
    /// 重排计费用量；内置 HTTP 实现取 usage.total_tokens。
    pub input_tokens: u64,
}

/// 语义数据失败；宿主穷尽映射至运行错误，保留协议与预算的区别。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SemanticFailure {
    /// 远端数据或组件回复违背语义协议。
    Protocol(String),
    /// 输入为空、过大或累计字节数溢出。
    Budget,
}

impl std::fmt::Display for SemanticFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Protocol(message) => formatter.write_str(message),
            Self::Budget => formatter.write_str("Budget"),
        }
    }
}
impl std::error::Error for SemanticFailure {}

/// 为真实 embedding HTTP 请求编码正文。
pub fn encode_embed_request(input: &EmbedRequest) -> serde_json::Value {
    serde_json::json!({
        "model": input.model, "input": input.text,
        "dimensions": input.dimensions, "encoding_format": "float",
    })
}

/// 为真实 rerank HTTP 请求编码正文。
pub fn encode_rerank_request(input: &RerankRequest) -> serde_json::Value {
    serde_json::json!({
        "model": input.model, "query": input.query,
        "documents": input.documents, "return_documents": false,
    })
}

#[derive(Deserialize)]
struct EmbeddingItem {
    index: u32,
    embedding: Vec<f64>,
}
#[derive(Deserialize)]
struct EmbeddingUsage {
    prompt_tokens: u64,
}

/// embedding HTTP 响应；仅用于真实 HTTP 解码与类型化回复构造。
#[derive(Deserialize)]
pub struct EmbedResponse {
    model: String,
    data: Vec<EmbeddingItem>,
    usage: EmbeddingUsage,
}

impl EmbedResponse {
    fn validate(&self) -> Result<(), SemanticFailure> {
        if self.data.len() != 1 {
            return Err(SemanticFailure::Protocol(
                "embedding必须返回一个向量".into(),
            ));
        }
        if self.data[0].index != 0 {
            return Err(SemanticFailure::Protocol("embedding index".into()));
        }
        Ok(())
    }

    /// 绑定请求代次；身份与数值由宿主在调用结束后复核。
    pub fn into_reply(
        self,
        generation: u64,
    ) -> Result<EmbedReply, SemanticFailure> {
        self.validate()?;
        let [item]: [EmbeddingItem; 1] =
            self.data.try_into().map_err(|_| {
                SemanticFailure::Protocol("embedding必须返回一个向量".into())
            })?;
        Ok(EmbedReply {
            model: self.model,
            generation,
            vector: item.embedding,
            input_tokens: self.usage.prompt_tokens,
        })
    }
}

#[derive(Deserialize)]
struct RerankItem {
    index: u32,
}
#[derive(Deserialize)]
struct RerankUsage {
    total_tokens: u64,
}

/// rerank HTTP 响应；保留位置与实际计费用量。
#[derive(Deserialize)]
pub struct RerankResponse {
    results: Vec<RerankItem>,
    usage: RerankUsage,
}

impl RerankResponse {
    /// 绑定请求身份；排列与用量由宿主在调用结束后复核。
    pub fn into_reply(self, model: String, generation: u64) -> RerankReply {
        RerankReply {
            model,
            generation,
            order: self.results.into_iter().map(|item| item.index).collect(),
            input_tokens: self.usage.total_tokens,
        }
    }
}

fn decode<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
) -> Result<T, SemanticFailure> {
    serde_json::from_slice(bytes)
        .map_err(|_| SemanticFailure::Protocol("语义HTTP响应格式".into()))
}

/// 解码 embedding HTTP 响应，首先核对唯一向量及其 index。
pub fn decode_embed_response(
    bytes: &[u8],
) -> Result<EmbedResponse, SemanticFailure> {
    let response: EmbedResponse = decode(bytes)?;
    response.validate()?;
    Ok(response)
}

/// 解码 rerank HTTP 响应；候选身份在受管调用结束后核对。
pub fn decode_rerank_response(
    bytes: &[u8],
) -> Result<RerankResponse, SemanticFailure> {
    decode(bytes)
}

impl EmbedReply {
    /// 核对模型、代次、维度、f32可表示的有限非零向量和实际输入用量。
    pub fn validate(
        &self,
        model: &str,
        generation: u64,
        dimensions: u32,
        max_input_bytes: u32,
    ) -> Result<(), SemanticFailure> {
        if self.model != model
            || self.generation != generation
            || self.vector.len() != dimensions as usize
            || self.vector.iter().any(|value| {
                !value.is_finite() || value.abs() > f64::from(f32::MAX)
            })
            || self.vector.iter().all(|value| *value == 0.0)
            || self.input_tokens > u64::from(max_input_bytes)
        {
            return Err(SemanticFailure::Protocol(
                "embedding模型/代次/维度/usage无效".into(),
            ));
        }
        Ok(())
    }
}

impl RerankReply {
    /// 核对模型、代次、候选完整排列和实际计费用量。
    pub fn validate(
        &self,
        model: &str,
        generation: u64,
        count: usize,
        max_input_bytes: u32,
    ) -> Result<(), SemanticFailure> {
        let unique: BTreeSet<_> = self.order.iter().copied().collect();
        if self.model != model
            || self.generation != generation
            || unique.len() != count
            || self.order.len() != count
            || unique.iter().any(|index| *index as usize >= count)
            || self.input_tokens > u64::from(max_input_bytes)
        {
            return Err(SemanticFailure::Protocol(
                "rerank模型/代次/排列/usage无效".into(),
            ));
        }
        Ok(())
    }
}

/// 用 UTF-8 字节数保守估算重排输入；累计溢出返回 Budget。
pub fn rerank_input_bytes(
    query: &str,
    documents: &[String],
) -> Result<usize, SemanticFailure> {
    documents
        .iter()
        .try_fold(query.len(), |sum, text| sum.checked_add(text.len()))
        .ok_or(SemanticFailure::Budget)
}

/// 发起持久预算预留前核对输入字节范围。
pub fn validate_input_bytes(
    bytes: usize,
    maximum: u32,
) -> Result<(), SemanticFailure> {
    if bytes == 0 || bytes > maximum as usize {
        return Err(SemanticFailure::Budget);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn protocol(message: &str) -> SemanticFailure {
        SemanticFailure::Protocol(message.into())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn embedding_values_preserve_identity_dimension_and_usage_rules(
            bits in proptest::collection::vec(any::<u64>(), 0..16),
            dimensions in 0u32..18,
            generation in any::<u64>(),
            tokens in 0u64..512,
            maximum in 0u32..512,
            same_model in any::<bool>(),
            same_generation in any::<bool>(),
        ) {
            let vector: Vec<_> = bits.into_iter().map(f64::from_bits).collect();
            let expected = same_model && same_generation
                && vector.len() == dimensions as usize
                && vector.iter().all(|v| v.is_finite() && v.abs() <= f64::from(f32::MAX))
                && vector.iter().any(|v| *v != 0.0)
                && tokens <= u64::from(maximum);
            let reply = EmbedReply {
                model: if same_model { "model" } else { "other" }.into(),
                generation: if same_generation { generation } else { generation.wrapping_add(1) },
                vector, input_tokens: tokens,
            };
            prop_assert_eq!(reply.validate("model", generation, dimensions, maximum).is_ok(), expected);
        }

        #[test]
        fn valid_embedding_changes_fail_with_the_original_protocol_message(
            values in proptest::collection::vec(1i32..1000, 1..24),
            generation in any::<u64>(), tokens in 0u32..1000, mutation in 0u8..8,
        ) {
            let dimensions = values.len() as u32;
            let mut reply = EmbedReply {
                model: "m".into(), generation,
                vector: values.into_iter().map(f64::from).collect(),
                input_tokens: u64::from(tokens),
            };
            match mutation {
                0 => {},
                1 => reply.model.push('x'),
                2 => reply.generation = generation.wrapping_add(1),
                3 => reply.vector.push(1.0),
                4 => reply.vector[0] = f64::NAN,
                5 => reply.vector[0] = f64::MAX,
                6 => reply.vector.fill(-0.0),
                _ => reply.input_tokens += 1,
            }
            let expected = if mutation == 0 { Ok(()) } else {
                Err(protocol("embedding模型/代次/维度/usage无效"))
            };
            prop_assert_eq!(reply.validate("m", generation, dimensions, tokens), expected);
        }

        #[test]
        fn valid_permutation_changes_fail_with_the_original_protocol_message(
            keys in proptest::collection::vec(any::<u64>(), 0..24),
            generation in any::<u64>(), tokens in 0u32..1000, mutation in 0u8..7,
        ) {
            let count = keys.len();
            let mut positions: Vec<_> = keys.into_iter().enumerate().collect();
            positions.sort_unstable_by_key(|(index, key)| (*key, *index));
            let mut reply = RerankReply {
                model: "m".into(), generation,
                order: positions.into_iter().map(|(index, _)| index as u32).collect(),
                input_tokens: u64::from(tokens),
            };
            match mutation {
                0 => {},
                1 => reply.model.push('x'),
                2 => reply.generation = generation.wrapping_add(1),
                3 => { if reply.order.pop().is_none() { reply.order.push(0); } },
                4 => {
                    if count > 1 { reply.order[0] = reply.order[1]; }
                    else { reply.order.push(0); }
                },
                5 => {
                    if count > 0 { reply.order[0] = count as u32; }
                    else { reply.order.push(0); }
                },
                _ => reply.input_tokens += 1,
            }
            let expected = if mutation == 0 { Ok(()) } else {
                Err(protocol("rerank模型/代次/排列/usage无效"))
            };
            prop_assert_eq!(reply.validate("m", generation, count, tokens), expected);
        }

        #[test]
        fn rerank_accepts_exact_permutations_and_bounded_usage(
            order in proptest::collection::vec(0u32..18, 0..18),
            count in 0usize..18,
            generation in any::<u64>(),
            tokens in 0u64..100,
            maximum in 0u32..100,
            same_model in any::<bool>(),
            same_generation in any::<bool>(),
        ) {
            let mut sorted = order.clone();
            sorted.sort_unstable();
            let expected = sorted == (0..count as u32).collect::<Vec<_>>()
                && tokens <= u64::from(maximum) && same_model && same_generation;
            let reply = RerankReply {
                model: if same_model { "model" } else { "other" }.into(),
                generation: if same_generation { generation } else { generation.wrapping_add(1) },
                order, input_tokens: tokens,
            };
            prop_assert_eq!(reply.validate("model", generation, count, maximum).is_ok(), expected);
        }

        #[test]
        fn http_embedding_shape_index_usage_and_request_fields(
            indices in proptest::collection::vec(0u32..4, 0..4),
            tokens in any::<u64>(), generation in any::<u64>(),
            dimensions in any::<u32>(), model in ".{0,16}", text in ".{0,32}",
        ) {
            let input = EmbedRequest {
                provider: "provider".into(), endpoint: "https://local/embed".into(),
                model: model.clone(), dimensions, generation, text: text.clone(),
            };
            prop_assert_eq!(encode_embed_request(&input), serde_json::json!({
                "model": model, "input": text, "dimensions": dimensions, "encoding_format": "float",
            }));
            let body = serde_json::json!({
                "model": input.model,
                "data": indices.iter().map(|index| serde_json::json!({
                    "index": index, "embedding": [0.5],
                })).collect::<Vec<_>>(),
                "usage": {"prompt_tokens": tokens},
            });
            let decoded = decode_embed_response(&serde_json::to_vec(&body).unwrap());
            if indices.len() != 1 {
                prop_assert_eq!(decoded.err(), Some(protocol("embedding必须返回一个向量")));
            } else if indices[0] != 0 {
                prop_assert_eq!(decoded.err(), Some(protocol("embedding index")));
            } else {
                let reply = decoded.unwrap().into_reply(generation).unwrap();
                prop_assert_eq!(reply.model, input.model);
                prop_assert_eq!(reply.generation, generation);
                prop_assert_eq!(reply.vector, vec![0.5]);
                prop_assert_eq!(reply.input_tokens, tokens);
            }
        }

        #[test]
        fn rerank_http_preserves_positions_and_utf8_budget(
            query in ".{0,24}", documents in proptest::collection::vec(".{0,24}", 0..8),
            order in proptest::collection::vec(any::<u32>(), 0..8),
            generation in any::<u64>(), tokens in any::<u64>(), maximum in 0u32..512,
        ) {
            let input = RerankRequest {
                provider: "provider".into(), endpoint: "https://local/rerank".into(),
                model: "ranker".into(), generation, query, documents,
            };
            prop_assert_eq!(encode_rerank_request(&input), serde_json::json!({
                "model": "ranker", "query": input.query,
                "documents": input.documents, "return_documents": false,
            }));
            let bytes = input.query.len() + input.documents.iter().map(String::len).sum::<usize>();
            prop_assert_eq!(rerank_input_bytes(&input.query, &input.documents), Ok(bytes));
            prop_assert_eq!(validate_input_bytes(bytes, maximum).is_ok(), bytes > 0 && bytes <= maximum as usize);
            let body = serde_json::json!({
                "results": order.iter().map(|index| serde_json::json!({"index": index})).collect::<Vec<_>>(),
                "usage": {"total_tokens": tokens},
            });
            let reply = decode_rerank_response(&serde_json::to_vec(&body).unwrap())
                .unwrap().into_reply(input.model.clone(), generation);
            prop_assert_eq!(reply.model, input.model);
            prop_assert_eq!(reply.generation, generation);
            prop_assert_eq!(reply.order, order);
            prop_assert_eq!(reply.input_tokens, tokens);
        }
    }

    #[test]
    fn malformed_http_and_wrong_usage_types_keep_protocol_failure() {
        for body in [
            "broken",
            "null",
            "{}",
            r#"{"model":"m","data":[{"index":-1,"embedding":[1]}],"usage":{"prompt_tokens":1}}"#,
            r#"{"model":"m","data":[{"index":0,"embedding":[1]}],"usage":{"prompt_tokens":-1}}"#,
            r#"{"model":"m","data":[{"index":0,"embedding":[1]}],"usage":{"prompt_tokens":1.5}}"#,
            r#"{"model":"m","data":[{"index":0,"embedding":[1e400]}],"usage":{"prompt_tokens":1}}"#,
        ] {
            assert_eq!(
                decode_embed_response(body.as_bytes()).err(),
                Some(protocol("语义HTTP响应格式"))
            );
        }
        for body in [
            "broken",
            "null",
            "{}",
            r#"{"results":[],"usage":{"total_tokens":-1}}"#,
        ] {
            assert_eq!(
                decode_rerank_response(body.as_bytes()).err(),
                Some(protocol("语义HTTP响应格式"))
            );
        }
    }

    #[test]
    fn numeric_limits_and_complete_permutations_have_successful_cases() {
        for vector in [
            vec![1.0],
            vec![f64::from(f32::MAX)],
            vec![f64::MIN_POSITIVE],
        ] {
            let reply = EmbedReply {
                model: "m".into(),
                generation: 1,
                vector,
                input_tokens: 7,
            };
            assert_eq!(reply.validate("m", 1, 1, 7), Ok(()));
        }
        for vector in [
            vec![0.0],
            vec![-0.0],
            vec![f64::NAN],
            vec![f64::INFINITY],
            vec![f64::NEG_INFINITY],
            vec![f64::MAX],
        ] {
            let reply = EmbedReply {
                model: "m".into(),
                generation: 1,
                vector,
                input_tokens: 7,
            };
            assert_eq!(
                reply.validate("m", 1, 1, 7),
                Err(protocol("embedding模型/代次/维度/usage无效"))
            );
        }
        for order in [vec![], vec![0], vec![2, 0, 1]] {
            let reply = RerankReply {
                model: "m".into(),
                generation: 1,
                order,
                input_tokens: 7,
            };
            assert_eq!(reply.validate("m", 1, reply.order.len(), 7), Ok(()));
        }
        assert_eq!(validate_input_bytes(0, 8), Err(SemanticFailure::Budget));
        assert_eq!(
            validate_input_bytes(usize::MAX, 8),
            Err(SemanticFailure::Budget)
        );
    }
}
