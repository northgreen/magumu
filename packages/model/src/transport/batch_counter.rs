use super::images::image_count;
use super::token_estimate::{self, EncodedAccumulator, EncodedItems, Input};
use super::{Function, HttpModel, InputMessage, ResponsesModel, Result};
use crate::{Error, attachments};

#[derive(Clone, Copy)]
pub(crate) enum Encoder<'a> {
    Chat(&'a HttpModel),
    Responses(&'a ResponsesModel),
}

pub(crate) fn count(
    encoder: Encoder<'_>,
    messages: &[InputMessage],
    tools: &[Function],
    complete: bool,
) -> Result<Input> {
    let mut counter = BatchCounter::new(encoder, tools, complete);
    counter.push(messages);
    counter.finish()
}

pub(crate) struct BatchCounter<'a> {
    encoder: Encoder<'a>,
    encoded: EncodedAccumulator,
    deferred_chat_items: EncodedItems,
    image_count: usize,
    image_tokens: usize,
    encoding_error: Option<Error>,
    complete: bool,
}

impl<'a> BatchCounter<'a> {
    pub(crate) fn new(
        encoder: Encoder<'a>,
        tools: &[Function],
        complete: bool,
    ) -> Self {
        Self {
            encoder,
            encoded: EncodedAccumulator::new(token_estimate::tool_values(
                tools,
            )),
            deferred_chat_items: EncodedItems::default(),
            image_count: 0,
            image_tokens: 0,
            encoding_error: None,
            complete,
        }
    }

    pub(crate) fn push(&mut self, messages: &[InputMessage]) {
        // Later batches can still trigger a request-wide image error.
        self.image_count =
            self.image_count.saturating_add(image_count(messages));
        if self.encoding_error.is_some()
            || self
                .encoder
                .http()
                .check_image_count(self.image_count)
                .is_err()
        {
            return;
        }
        self.image_tokens = self
            .image_tokens
            .saturating_add(attachments::image_tokens(messages));
        self.encoding_error = self.encode(messages).err();
    }

    fn encode(&mut self, messages: &[InputMessage]) -> Result<()> {
        match self.encoder {
            Encoder::Chat(model) => {
                for message in messages {
                    if message.role != "tool" {
                        self.encoded
                            .flush_deferred(&mut self.deferred_chat_items);
                    }
                    let (item, deferred) = model.chat_item(message, false)?;
                    self.encoded.extend([&item]);
                    if let Some(deferred) = deferred {
                        self.deferred_chat_items.push(&deferred);
                    }
                }
            }
            Encoder::Responses(model) => {
                let mut items = Vec::new();
                for message in messages {
                    model.message(message, &mut items, false)?;
                    self.encoded.extend(&items);
                    items.clear();
                }
            }
        }
        Ok(())
    }

    pub(crate) fn finish(mut self) -> Result<Input> {
        self.encoder.http().check_image_count(self.image_count)?;
        if let Some(error) = self.encoding_error {
            return Err(error);
        }
        self.encoded.flush_deferred(&mut self.deferred_chat_items);
        Ok(self.encoded.finish(self.image_tokens, self.complete))
    }
}

impl Encoder<'_> {
    fn http(&self) -> &HttpModel {
        match self {
            Self::Chat(model) => model,
            Self::Responses(model) => &model.0,
        }
    }
}

#[cfg(test)]
mod tests;
