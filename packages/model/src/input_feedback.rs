//! 有界解析供应商明确报告的输入 token 超限计数。

/// 同一次被拒绝请求的实际输入用量和服务端输入上限。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputTokenFeedback {
    /// 服务端报告的实际输入 token 数。
    pub actual: usize,
    /// 服务端允许的最大输入 token 数。
    pub limit: usize,
}

impl InputTokenFeedback {
    /// 解析 HTTP 400/413 的已知完整超限格式。
    /// 计数须为正整数且实际用量超过上限；额外内容和重复计数拒绝。
    pub fn from_http(status: u16, message: &str) -> Option<Self> {
        if !matches!(status, 400 | 413) || message.len() > 256 {
            return None;
        }
        let counts = message
            .strip_prefix("number of input tokens (")?
            .strip_suffix(") limit.")?;
        let (actual, limit) =
            counts.split_once(") has exceeded max_prompt_tokens (")?;
        let actual = positive_count(actual)?;
        let limit = positive_count(limit)?;
        (actual > limit).then_some(Self { actual, limit })
    }

    pub(crate) fn from_error(error: &crate::Failure) -> Option<Self> {
        let crate::Failure::ModelHttp {
            status, message, ..
        } = error
        else {
            return None;
        };
        Self::from_http(*status, message)
    }

    pub(crate) fn into_error(self) -> crate::Failure {
        crate::Failure::ModelHttp {
            status: 400,
            code: None,
            message: format!(
                "number of input tokens ({}) has exceeded \
                 max_prompt_tokens ({}) limit.",
                self.actual, self.limit,
            ),
            retry_after_ms: None,
        }
    }
}

fn positive_count(value: &str) -> Option<usize> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok().filter(|count| *count > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn siliconflow_20261212_input_overflow() {
        let message = "number of input tokens (132689) has exceeded \
            max_prompt_tokens (131072) limit.";
        assert_eq!(
            InputTokenFeedback::from_http(400, message),
            Some(InputTokenFeedback {
                actual: 132689,
                limit: 131072
            }),
        );
    }

    proptest! {
        #[test]
        fn accepts_only_complete_positive_overflow(
            actual in any::<usize>(), limit in any::<usize>(),
            status in prop::sample::select(vec![200, 400, 401, 413, 429, 500]),
        ) {
            let feedback = InputTokenFeedback { actual, limit };
            let crate::Failure::ModelHttp { message, .. } =
                feedback.into_error() else { unreachable!() };
            let expected = (matches!(status, 400 | 413)
                && limit > 0 && actual > limit).then_some(feedback);
            prop_assert_eq!(
                InputTokenFeedback::from_http(status, &message), expected,
            );
        }

        #[test]
        fn refuses_ambiguous_trailing_duplicate_and_overflow_counts(
            actual in 2usize..usize::MAX,
            extra in "[a-zA-Z0-9 ]{1,32}",
        ) {
            let crate::Failure::ModelHttp { message, .. } =
                (InputTokenFeedback { actual, limit: 1 }).into_error()
                else { unreachable!() };
            for malformed in [
                format!("{extra}{message}"),
                format!("{message}{extra}"),
                format!("{message}{message}"),
                message.replace(&format!("({actual})"), "(+2)"),
                message.replace(&format!("({actual})"), "(2 or 3)"),
                message.replace(&format!("({actual})"), "()"),
                message.replace(&format!("({actual})"),
                    &format!("({}0)", usize::MAX)),
            ] {
                prop_assert_eq!(
                    InputTokenFeedback::from_http(400, &malformed), None,
                );
            }
        }
    }
}
